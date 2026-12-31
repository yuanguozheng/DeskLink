//! Shared frame transport for the X11 and interactive desktop hosts.
use crate::{video::*, wire::*};
use anyhow::Result;
use std::{
    collections::VecDeque,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
pub fn target(codec: &str, rate: u8) -> u8 {
    if codec == "hevc" {
        ((rate as u16 * 3 + 2) / 5) as u8
    } else {
        rate
    }
}
// Borrow only unused link capacity. Keep at most one frame of credit and
// require prompt receipts before increasing the rate within a frame.
struct Burst {
    last: Instant,
    credit: u64,
    local: u8,
    sent: VecDeque<(Instant, usize)>,
    in_window: usize,
    fast: u8,
    hold: Instant,
}
impl Burst {
    fn new(now: Instant) -> Self {
        Self {
            last: now,
            credit: 0,
            local: 0,
            sent: VecDeque::new(),
            in_window: 0,
            fast: 0,
            hold: now,
        }
    }
    fn pause(&mut self, now: Instant) {
        self.fast = 0;
        self.local = 0;
        self.credit = 0;
        self.hold = now + Duration::from_secs(2);
    }
    fn feedback(&mut self, now: Instant, residual: Duration) {
        if residual < Duration::from_micros(1650) && now >= self.hold {
            self.local = self.local.saturating_add(1);
        } else if residual >= Duration::from_millis(2) {
            self.local = 0;
        } else {
            self.local = self.local.saturating_sub(2);
        }
        if residual > Duration::from_millis(5) {
            self.pause(now)
        } else if now >= self.hold && residual < Duration::from_millis(2) {
            self.fast = self.fast.saturating_add(1);
        } else if now >= self.hold {
            self.fast = self.fast.min(11).saturating_sub(2);
        }
    }
    fn rate(&mut self, now: Instant, bytes: usize, limit: u8, normal: u64) -> u64 {
        let budget = limit as u64;
        let lan = self.fast >= 12 && self.local >= 18;
        let window = if lan { 16_667 } else { 12_000 };
        let elapsed = now
            .duration_since(self.last)
            .as_micros()
            .min(window as u128) as u64;
        self.last = now;
        let bits =
            (bytes as u64).div_ceil(CHUNK as u64) * (CHUNK as u64 + DATAGRAM_OVERHEAD as u64) * 8;
        self.credit = (self.credit + elapsed * budget).min(window * budget);
        let available = self.credit;
        self.credit = self.credit.saturating_sub(bits);
        if self.fast < 6 || limit < 40 || now < self.hold {
            return normal;
        }
        let max_rate = if lan {
            (budget * 6).min(480)
        } else {
            (budget * if self.fast < 12 { 2 } else { 4 }).min(360)
        };
        // Beyond the saved credit, the normal budget pays for every bit.
        let us = bits.saturating_sub(available).div_ceil(budget).max(1);
        normal.max(max_rate.min(bits / us))
    }
    // Limit actual UDP bytes in any trailing 10 ms, even when two frames
    // finish encoding almost simultaneously. Keep the normal SSH path separate.
    fn gate(&mut self, now: Instant, bytes: usize, limit: u8) -> Option<Duration> {
        const SPAN: Duration = Duration::from_millis(10);
        while let Some(&(at, n)) = self.sent.front() {
            if now.duration_since(at) < SPAN {
                break;
            }
            self.in_window -= n;
            self.sent.pop_front();
        }
        let cap = limit as usize * 2500;
        if self.in_window + bytes > cap {
            if let Some(&(at, _)) = self.sent.front() {
                return Some(SPAN.saturating_sub(now.duration_since(at)));
            }
        }
        self.sent.push_back((now, bytes));
        self.in_window += bytes;
        None
    }
}
pub struct Link {
    pub budget: u8,
    limit: u8,
    initial: u8,
    dynamic: bool,
    sample_start: Instant,
    sample_bytes: usize,
    high_refresh: bool,
    sample_frames: u32,
    pub auto: bool,
    stream_cut: Option<Instant>,
    stream_pressure: Option<Instant>,
    prefer_stream: bool,
    stream_rate: u8,
    fast_acks: u32,
    try_datagrams: bool,
    pub udp: bool,
    socket: Option<UdpSocket>,
    other_family: Option<UdpSocket>,
    peer: Option<SocketAddr>,
    tx: Datagram,
    rx: Datagram,
    probe: Option<Instant>,
    hold: Instant,
    backoff: u64,
    good: Instant,
    changed: Instant,
    id: u32,
    history: VecDeque<(Frame, Instant, Instant)>,
    pub trace: bool,
    pub burst: bool,
    pacer: Burst,
    last_ack: u32,
    awaiting_ack: Option<Instant>,
    delay: f64,
    losses: u32,
    refresh_hold: bool,
    pressure_since: Option<Instant>,
    peak_lag: u32,
    peak_ack_ms: f64,
    pressure_cuts: u32,
    traffic: crate::traffic::Traffic,
}
impl Link {
    pub fn new(s: Option<UdpSocket>, key: &[u8; 32]) -> Self {
        let now = Instant::now();
        Self {
            budget: 75,
            limit: 75,
            initial: 75,
            dynamic: false,
            sample_start: now,
            sample_bytes: 0,
            high_refresh: false,
            sample_frames: 0,
            auto: true,
            stream_cut: None,
            stream_pressure: None,
            prefer_stream: false,
            stream_rate: 0,
            fast_acks: 0,
            try_datagrams: false,
            udp: false,
            socket: s,
            other_family: None,
            peer: None,
            tx: Datagram::new(key, 1),
            rx: Datagram::new(key, 2),
            probe: None,
            hold: now,
            backoff: 2,
            good: now,
            changed: now,
            id: 0,
            history: VecDeque::new(),
            trace: false,
            burst: false,
            pacer: Burst::new(now),
            last_ack: 0,
            awaiting_ack: None,
            delay: 0.,
            losses: 0,
            refresh_hold: false,
            pressure_since: None,
            peak_lag: 0,
            peak_ack_ms: 0.,
            pressure_cuts: 0,
            traffic: crate::traffic::Traffic::new("media_tx_mbps"),
        }
    }
    // Keep probing both families while a healthy reliable stream carries
    // video. Try UDP on sustained ACK pressure, never on a single late ACK.
    #[cfg(any(windows, test))]
    pub fn prefer_stream(&mut self, enabled: bool) {
        self.stream_cut = None;
        self.prefer_stream = enabled;
        self.stream_rate = self.budget;
        self.reset_sample(Instant::now());
        self.stream_pressure = None;
        self.try_datagrams = false;
    }
    pub fn ack_delay_ms(&self) -> f64 {
        self.delay
    }
    pub fn take_pressure_stats(&mut self) -> (u32, f64, u32) {
        (
            std::mem::take(&mut self.peak_lag),
            std::mem::take(&mut self.peak_ack_ms),
            std::mem::take(&mut self.pressure_cuts),
        )
    }
    pub fn manual(&mut self, rate: u8) {
        self.configure(rate, false);
    }
    pub fn configure(&mut self, initial: u8, dynamic: bool) {
        let now = Instant::now();
        self.pacer = Burst::new(now);
        self.stream_pressure = None;
        self.stream_cut = None;
        self.budget = initial.clamp(8, 160);
        self.initial = self.budget;
        self.pressure_since = None;
        self.dynamic = dynamic;
        self.limit = if dynamic { 160 } else { self.budget };
        self.changed = now;
        self.good = now;
        self.reset_sample(now);
    }
    // AMF CLI has to tear down capture to change bitrate. Avoid restarting
    // mid-ramp when the next ACK sample is likely to raise it again.
    pub fn rate_settled(&self, encoded: u8, now: Instant) -> bool {
        !self.prefer_stream
            || !self.dynamic
            || self.udp
            || self.budget <= encoded
            || self.budget >= self.limit
            || now.saturating_duration_since(self.changed) >= Duration::from_secs(2)
    }
    fn reset_sample(&mut self, at: Instant) {
        self.sample_start = at;
        self.sample_bytes = 0;
        self.sample_frames = 0;
        self.fast_acks = 0;
    }
    // Count delivered video, not the instantaneous UDP burst speed. Bound each
    // frame's contribution so one large IDR cannot drive the next increase.
    fn delivered(&mut self, at: Instant, size: usize, target_mbps: u8) {
        let elapsed = at.saturating_duration_since(self.sample_start);
        if elapsed > Duration::from_secs(2) {
            self.reset_sample(at);
            return;
        }
        self.sample_bytes += size.min(target_mbps as usize * 5000);
        self.sample_frames += 1;
        if elapsed < Duration::from_millis(800) {
            return;
        }
        // A busy encoder can saturate its byte target while missing frames.
        // Scale the healthy ACK threshold with the negotiated frame cadence.
        let us = elapsed.as_micros() as u64;
        let smooth =
            self.sample_frames as u64 * 1_000_000 >= us * if self.high_refresh { 110 } else { 55 };
        let bits = self.sample_bytes as u64 * 8;
        let target_bits = us * target_mbps as u64;
        // During a deferred AMF restart the current encoder cannot fill the
        // proposed budget. Only continue probing if most individual TCP
        // frames already made the round trip at twice the proposed rate.
        let constrained = self.prefer_stream
            && self.dynamic
            && !self.udp
            && self.stream_rate < self.budget
            && self.fast_acks * 4 >= self.sample_frames * 3
            && self.delay < 8.
            && bits * 10 >= us * u64::from(self.stream_rate) * 7;
        let busy = smooth && (bits * 10 >= target_bits * 7 || constrained);
        // Scroll alignment can reduce actual HEVC traffic far below the
        // nominal encoder target. On a healthy LAN allow measured activity
        // to restore the initial budget, but do not probe above it on idles.
        // A quiet desktop may never reach 2 Mbps. Restore headroom after
        // a longer clean interval without generating any extra test traffic.
        let idle_lan =
            self.delay < 8. && at.saturating_duration_since(self.good) >= Duration::from_secs(6);
        let recovering = self.budget < self.initial
            && smooth
            && self.delay < 15.
            && (idle_lan || (bits * 4 >= target_bits && bits >= us * 2));
        self.reset_sample(at);
        if at.saturating_duration_since(self.good) >= Duration::from_secs(2)
            && at.saturating_duration_since(self.changed) >= Duration::from_millis(600)
            && self.delay < 30.
        {
            self.backoff = 2;
            self.losses = 0;
            if self.budget < self.limit && (!self.dynamic || busy || recovering) {
                let cap = if recovering { self.initial } else { self.limit };
                self.budget = (self.budget + (self.budget / 8).max(2)).min(cap);
                self.changed = at;
            }
        }
    }
    pub fn loss(&mut self) {
        self.loss_at(Instant::now());
    }
    fn loss_at(&mut self, t: Instant) {
        self.pressure_since = None;
        self.good = t;
        self.reset_sample(t);
        self.pacer.pause(t);
        if t.saturating_duration_since(self.changed) > Duration::from_millis(220) {
            self.budget = ((self.budget as u16 * 3 / 4) as u8).max(8);
            self.changed = t
        }
        self.losses += 1;
        if self.high_refresh && self.losses >= 3 && self.budget <= self.initial / 2 {
            self.refresh_hold = true;
        }
    }
    // Require sustained recovery before another encoder restart. Idle SCK
    // streams send sparse heartbeats, so never infer overload from FPS alone.
    pub fn refresh_allowed(&mut self, now: Instant) -> bool {
        if self.refresh_hold
            && now.saturating_duration_since(self.good) >= Duration::from_secs(15)
            && u16::from(self.budget) * 4 >= u16::from(self.initial) * 3
            && self.delay < 30.
        {
            self.refresh_hold = false;
        }
        !self.refresh_hold
    }
    // Returning a batch of ACKs after one scheduler stall is not sustained
    // congestion. Measure time on the receive path, not ACK count or the
    // sender's processing time. Actual frame losses still bypass this filter.
    fn pressure(&mut self, at: Instant) {
        let since = *self.pressure_since.get_or_insert(at);
        self.good = at;
        self.reset_sample(at);
        self.pacer.pause(at);
        // Rate cuts reset pressure_since. Keep the longer path decision
        // independent, clearing it on the first healthy ACK or fallback.
        if self.prefer_stream && self.auto && !self.udp && at >= self.hold {
            let start = *self.stream_pressure.get_or_insert(at);
            if at.saturating_duration_since(start) >= Duration::from_millis(500) {
                self.try_datagrams = true;
            }
        }
        if at.saturating_duration_since(since) >= Duration::from_millis(100) {
            // AMF CLI needs two one-second load windows before reconfiguration.
            // Without a settling interval, eight ACK cuts can run against
            // the same encoder setting. Actual packet loss bypasses this gate.
            if self.prefer_stream
                && self
                    .stream_cut
                    .is_some_and(|cut| at.saturating_duration_since(cut) < Duration::from_secs(2))
            {
                return;
            }
            let old = self.budget;
            self.loss_at(at);
            if self.prefer_stream && old != self.budget {
                self.stream_cut = Some(at);
            }
            self.pressure_cuts += u32::from(old != self.budget);
        }
    }
    pub fn fallback(&mut self) {
        self.stream_pressure = None;
        self.try_datagrams = false;
        self.udp = false;
        self.pacer.pause(Instant::now());
        self.probe = None;
        self.hold = Instant::now() + Duration::from_secs(self.backoff);
        self.backoff = (self.backoff * 2).min(30);
        self.loss()
    }
    pub fn probe_reset(&mut self) {
        self.stream_pressure = None;
        self.try_datagrams = false;
        self.pacer = Burst::new(Instant::now());
        self.probe = None;
        self.udp = false;
    }
    pub fn probe(&mut self) {
        if self.auto && self.peer.is_some() && Instant::now() >= self.hold {
            self.probe = Some(Instant::now())
        }
    }
    // A relay can keep draining the pipe after the client disappears. Only
    // progress on complete frames proves that the return path still works.
    pub fn feedback_expired(&self, now: Instant) -> bool {
        self.awaiting_ack
            .is_some_and(|since| now.saturating_duration_since(since) >= Duration::from_secs(8))
    }
    pub fn ack(&mut self, id: u32, at: Instant) {
        if id <= self.last_ack || id > self.id {
            return;
        }
        self.last_ack = id;
        self.peak_lag = self.peak_lag.max(self.id - id);
        self.awaiting_ack = (id < self.id).then_some(at);
        if let Some((f, sent, done)) = self.history.iter().find(|(f, _, _)| f.m.id == id) {
            if self.burst && self.udp {
                self.pacer.feedback(at, at.duration_since(*done));
            }
            let elapsed = at.duration_since(*sent);
            if self.trace {
                let line = format!(
                    "path_tx id={id} host_us={} ack_us={} bytes={}",
                    sent.duration_since(f.arrived).as_micros(),
                    elapsed.as_micros(),
                    f.m.size
                );
                eprintln!("{line}");
            }
            let ms = elapsed.as_secs_f64() * 1000.;
            self.peak_ack_ms = self.peak_ack_ms.max(ms);
            self.delay = if self.delay == 0. {
                ms
            } else {
                self.delay * 0.8 + ms * 0.2
            };
            if (ms > 45. && self.delay > 45.)
                || self.id - id >= if f.m.high_refresh { 8 } else { 4 }
            {
                self.pressure(at)
            } else {
                self.stream_pressure = None;
                self.pressure_since = None;
                // Linux HEVC encodes at 60% of the transport budget.
                let goal = if cfg!(target_os = "linux") && f.m.hevc {
                    target("hevc", self.budget)
                } else {
                    self.budget
                };
                if self.prefer_stream
                    && !self.udp
                    && !elapsed.is_zero()
                    && f.m.size as u128 * 8
                        >= elapsed.as_micros().max(1) * u128::from(self.budget) * 2
                {
                    self.fast_acks += 1;
                }
                self.delivered(at, f.m.size, goal);
            }
        } else if self.id - id >= if self.high_refresh { 16 } else { 8 } {
            // ACK already evicted from the repair queue: never treat it as fast.
            self.pressure(at);
        }
    }
    pub fn repair(&mut self, out: &Output, id: u32, indices: Vec<u16>) -> Result<()> {
        if indices.len() > 256 {
            return Ok(());
        }
        if let Some((f, _, _)) = self.history.iter().find(|(f, _, _)| f.m.id == id) {
            self.pacer.pause(Instant::now());
            let mut h = [0; 6];
            h[..4].copy_from_slice(&id.to_be_bytes());
            for i in indices {
                if let Some(rest) = f.data.get(i as usize * CHUNK..) {
                    h[4..].copy_from_slice(&i.to_be_bytes());
                    let n = rest.len().min(CHUNK);
                    send(out, REPAIR, &h, &rest[..n])?;
                    self.traffic.add(n + 11);
                }
            }
            if self.dynamic {
                self.good = Instant::now();
                self.reset_sample(self.good);
            }
            if self.losses >= 3 {
                self.fallback()
            } else {
                self.losses += 1
            }
        }
        Ok(())
    }
    // Windows IPv6 sockets are v6-only by default. Both families share one
    // advertised port and one authenticated datagram sequence per direction.
    pub fn bind_media(key: &[u8; 32]) -> (Self, u16) {
        let bind = |addr: &str| {
            let s = UdpSocket::bind(addr).ok()?;
            s.set_nonblocking(true).ok()?;
            Some(s)
        };
        let first = bind("[::]:0").or_else(|| bind("0.0.0.0:0"));
        let addr = first.as_ref().and_then(|s| s.local_addr().ok());
        let port = addr.map_or(0, |a| a.port());
        let mut link = Self::new(first, key);
        if addr.is_some_and(|a| a.is_ipv6()) {
            // On systems with dual-stack IPv6 this bind can fail because
            // the primary socket already receives IPv4-mapped traffic.
            link.other_family = bind(&format!("0.0.0.0:{port}"));
        }
        (link, port)
    }
    fn probes(&mut self) {
        let mut swap = false;
        for (alternate, s) in [(false, &self.socket), (true, &self.other_family)] {
            let Some(s) = s else { continue };
            let mut buf = [0; 1280];
            for _ in 0..32 {
                let Ok((n, peer)) = s.recv_from(&mut buf) else {
                    break;
                };
                let old = self.rx.highest();
                if let Some((0, _, [])) = self.rx.open(&mut buf[..n]) {
                    if self.rx.highest() > old {
                        swap = alternate;
                        self.peer = Some(peer);
                        let _ = self.tx.transmit(s, peer, 0, 0, &[]);
                    }
                }
            }
        }
        if swap {
            std::mem::swap(&mut self.socket, &mut self.other_family);
        }
        self.udp = self.auto
            && (!self.prefer_stream || self.try_datagrams)
            && self
                .probe
                .is_some_and(|t| t.elapsed() < Duration::from_millis(950))
            && self.peer.is_some()
            && Instant::now() >= self.hold;
    }
    pub fn send_frame(
        &mut self,
        out: &Output,
        mut f: Frame,
        mut wait: impl FnMut(Instant),
    ) -> Result<()> {
        self.probes();
        self.id = self
            .id
            .checked_add(1)
            .ok_or_else(|| anyhow::anyhow!("sequence exhausted"))?;
        if self.high_refresh != f.m.high_refresh {
            self.high_refresh = f.m.high_refresh;
            self.reset_sample(Instant::now());
        }
        f.m.id = self.id;
        f.m.rate = self.budget;
        let h = f.m.pack();
        let now = Instant::now();
        // Carry frame boundaries over SSH. Encrypted fragments may arrive earlier.
        if self.udp && f.m.size <= 512 * 1024 {
            let s = self.socket.as_ref().unwrap();
            let peer = self.peer.unwrap();
            let rate = (f.m.size as u64)
                .div_ceil(if self.high_refresh { 200 } else { 400 })
                .clamp(self.budget as u64 / 2, self.budget as u64 * 11 / 10);
            let rate = if self.burst {
                self.pacer.rate(now, f.m.size, self.budget, rate)
            } else {
                rate
            };
            let mut failed = false;
            for (i, chunk) in f.data.chunks(CHUNK).enumerate() {
                if i > 0 && i % 4 == 0 {
                    let due = Duration::from_micros((i * CHUNK * 8) as u64 / rate);
                    wait(now + due);
                }
                if self.burst && self.budget >= 40 && i % 4 == 0 {
                    let size = (f.data.len() - i * CHUNK).min(4 * CHUNK);
                    let bytes = size + size.div_ceil(CHUNK) * DATAGRAM_OVERHEAD;
                    while let Some(delay) = self.pacer.gate(Instant::now(), bytes, self.budget) {
                        wait(Instant::now() + delay);
                    }
                }
                match self.tx.transmit(s, peer, self.id, i as u16, chunk) {
                    Ok(n) => self.traffic.add(n),
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            if failed {
                self.fallback();
                send(out, VIDEO, &h, &f.data)?;
                self.traffic.add(f.data.len() + h.len() + 5);
            } else {
                send(out, ANNOUNCE, &h, &[])?;
                self.traffic.add(h.len() + 5);
            }
        } else {
            send(out, VIDEO, &h, &f.data)?;
            self.traffic.add(f.data.len() + h.len() + 5);
        }
        let done = Instant::now();
        self.awaiting_ack.get_or_insert(done);
        self.history.push_back((f, now, done));
        while self.history.len() > if self.high_refresh { 16 } else { 8 } {
            self.history.pop_front();
        }
        Ok(())
    }
}
#[test]
fn budget() {
    let mut l = Link::new(None, &[0; 32]);
    l.manual(160);
    l.changed -= Duration::from_secs(1);
    l.loss();
    assert!(l.budget < 160);
    assert_eq!(target("hevc", 75), 45);
    l.fallback();
    assert!(!l.udp)
}
#[test]
fn probe_after_loss() {
    let mut l = Link::new(None, &[1; 32]);
    l.peer = Some("127.0.0.1:23456".parse().unwrap());
    l.probe();
    l.probes();
    assert!(l.udp);
    l.fallback();
    l.probe();
    l.probes();
    assert!(!l.udp);
    l.hold = Instant::now() - Duration::from_secs(1);
    l.probe();
    l.probes();
    assert!(l.udp);
    l.auto = false;
    l.probes();
    assert!(!l.udp)
}

#[test]
fn burst_requires_fast_receipts_and_spare_credit() {
    let t = Instant::now();
    let mut b = Burst::new(t);
    let now = t + Duration::from_millis(20);
    assert_eq!(b.rate(now, 90_000, 75, 82), 82);
    for _ in 0..12 {
        b.feedback(now, Duration::from_micros(600));
    }
    let full = now + Duration::from_millis(20);
    assert_eq!(b.rate(full, 100_000, 75, 82), 300);
    assert_eq!(b.rate(full, 100_000, 75, 82), 82);
    let later = full + Duration::from_millis(20);
    assert_eq!(b.rate(later, 20_000, 24, 26), 26);
    b.feedback(later, Duration::from_millis(8));
    for _ in 0..15 {
        b.feedback(later, Duration::from_micros(100));
    }
    assert_eq!(b.rate(later + Duration::from_secs(1), 20_000, 75, 50), 50);
    for _ in 0..6 {
        b.feedback(later + Duration::from_secs(3), Duration::from_micros(100));
    }
    assert_eq!(b.rate(later + Duration::from_secs(3), 20_000, 75, 50), 150);
}

#[test]
fn paced_groups_share_a_rolling_window_across_frame_boundaries() {
    let t = Instant::now();
    let mut b = Burst::new(t);
    let later = |n| t + Duration::from_millis(n);
    assert_eq!(b.gate(t, 70_000, 40), None);
    assert_eq!(b.gate(later(7), 30_000, 40), None);
    assert_eq!(b.gate(later(9), 1, 40), Some(Duration::from_millis(1)));
    assert_eq!(b.gate(later(10), 70_000, 40), None);
    assert_eq!(b.gate(later(10), 1, 40), Some(Duration::from_millis(7)));
    assert_eq!(b.gate(later(20), 100_000, 40), None);
    assert_eq!(b.sent.len(), 1);
}

#[test]
fn short_residual_is_required_for_the_highest_rate() {
    let t = Instant::now();
    let mut b = Burst::new(t);
    for _ in 0..40 {
        b.feedback(t, Duration::from_micros(1850));
    }
    let mut now = t + Duration::from_millis(18);
    assert_eq!(b.rate(now, 100_000, 75, 82), 300);
    for _ in 0..18 {
        b.feedback(now, Duration::from_micros(950));
    }
    now += Duration::from_millis(18);
    assert_eq!(b.rate(now, 130_000, 75, 82), 450);
    b.feedback(now, Duration::from_millis(3));
    now += Duration::from_millis(18);
    assert_eq!(b.rate(now, 100_000, 75, 82), 150);
    b.pause(now);
    now += Duration::from_millis(18);
    assert_eq!(b.rate(now, 100_000, 75, 82), 82);
}

#[test]
fn dynamic_budget_tracks_demand_and_respects_congestion() {
    fn window(l: &mut Link, bytes: usize) {
        let start = l.sample_start;
        for n in 1..=50 {
            l.delivered(
                start + Duration::from_millis(n * 16),
                if n == 1 { 1_000_000 } else { bytes },
                l.budget,
            );
        }
    }
    let mut l = Link::new(None, &[0; 32]);
    l.configure(75, true);
    for _ in 0..5 {
        window(&mut l, 1000);
    }
    assert_eq!(l.budget, 75);
    // High byte rate, but only 40 fps. Do not increase encoder pressure.
    let start = l.sample_start;
    for n in 1..=32 {
        l.delivered(start + Duration::from_millis(n * 25), 250000, 75);
    }
    assert_eq!(l.budget, 75);
    l.delay = 35.;
    window(&mut l, 160000);
    assert_eq!(l.budget, 75);
    l.delay = 8.;
    window(&mut l, 160000);
    assert!(l.budget > 75);
    for _ in 0..12 {
        window(&mut l, 350000);
    }
    assert_eq!(l.budget, 160);
    l.changed = Instant::now() - Duration::from_secs(1);
    l.loss();
    assert_eq!(l.budget, 120);
    window(&mut l, 350000);
    assert_eq!(l.budget, 120);
    for _ in 0..3 {
        window(&mut l, 350000);
    }
    assert!(l.budget > 120);
    l.manual(35);
    for _ in 0..5 {
        window(&mut l, 150000);
    }
    assert_eq!(l.budget, 35);
}

#[test]
fn only_new_valid_video_acks_extend_session() {
    let start = Instant::now();
    let later = start + Duration::from_secs(8);
    let mut link = Link::new(None, &[0; 32]);
    assert!(!link.feedback_expired(later));
    link.id = 3;
    link.awaiting_ack = Some(start);
    link.ack(1, start);
    link.ack(1, later);
    link.ack(4, later);
    link.probe_reset();
    assert!(link.feedback_expired(later));
    link.ack(2, later);
    assert!(!link.feedback_expired(later + Duration::from_secs(7)));
    assert!(link.feedback_expired(later + Duration::from_secs(8)));
    link.ack(3, later);
    assert!(!link.feedback_expired(later + Duration::from_secs(60)));
}

#[test]
fn low_delay_scroll_recovers_without_requiring_a_saturated_encoder() {
    let mut link = Link::new(None, &[0; 32]);
    link.configure(75, true);
    link.delay = 4.;
    link.budget = 43;
    // 4K portrait x265, 96 rows per frame: ~13 Mbps at a 26 Mbps target.
    for (delay, bytes) in [(4., 1000), (24., 27000)] {
        link.delay = delay;
        for _ in 0..5 {
            let t = link.sample_start;
            for n in 1..=48 {
                link.delivered(
                    t + Duration::from_micros(n * 16667),
                    bytes,
                    target("hevc", link.budget),
                );
            }
        }
        assert_eq!(link.budget, 43);
    }
    link.delay = 4.;
    for _ in 0..14 {
        let t = link.sample_start;
        for n in 1..=48 {
            link.delivered(
                t + Duration::from_micros(n * 16667),
                27000,
                target("hevc", link.budget),
            );
        }
    }
    assert_eq!(link.budget, 75);
}

#[test]
fn periodic_ack_batches_do_not_crush_idle_budget() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(75, true);
    let start = Instant::now();
    // 60 Hz desktop, 0.48 Mbps, all frames delivered. Every 48 seconds,
    // eight ACKs arrive together after a short pause on the return path.
    for n in 1..=10 * 2880u32 {
        let now = start + Duration::from_micros(n as u64 * 16667);
        l.id = n;
        let m = Meta {
            high_refresh: false,
            id: n,
            size: 1000,
            w: 2160,
            h: 3840,
            key: false,
            hevc: true,
            rate: l.budget,
        };
        l.history.push_back((
            Frame {
                m,
                data: vec![],
                arrived: now,
            },
            now,
            now,
        ));
        if l.history.len() > 8 {
            l.history.pop_front();
        }
        let at = now + Duration::from_micros(500);
        if n % 2880 == 0 {
            for id in n - 7..=n {
                l.ack(id, at);
            }
        } else if n % 2880 <= 2872 {
            l.ack(n, at);
        }
    }
    assert_eq!(l.budget, 75);
}

#[test]
fn idle_lan_recovers_only_to_initial_after_congestion() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(75, true);
    l.budget = 8;
    l.delay = 0.6;
    let start = l.sample_start;
    for n in 1..=1800 {
        l.delivered(
            start + Duration::from_micros(n * 16667),
            1000,
            target("hevc", l.budget),
        );
    }
    assert_eq!(l.budget, 75);
}

#[test]
fn sustained_ack_pressure_and_frame_loss_still_cut_budget() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(75, true);
    let t = l.changed + Duration::from_secs(1);
    for i in 1..=8 {
        l.id = i + 9;
        l.ack(i, t + Duration::from_millis(i as u64 * 16));
    }
    assert_eq!(l.budget, 56);
    assert_eq!(l.take_pressure_stats(), (9, 0., 1));
    assert_eq!(l.take_pressure_stats(), (0, 0., 0));
    l.changed = Instant::now() - Duration::from_secs(1);
    l.fallback();
    assert_eq!(l.budget, 42);
}

#[test]
fn refresh_recovery_requires_stable_budget_and_delay() {
    let mut link = Link::new(None, &[0; 32]);
    link.configure(75, true);
    link.high_refresh = true;
    let start = Instant::now();
    for i in 1..=3 {
        let now = start + Duration::from_secs(i);
        link.loss_at(now);
        assert_eq!(link.refresh_allowed(now), i < 3);
    }
    link.high_refresh = false;
    assert!(!link.refresh_allowed(start + Duration::from_secs(20)));
    link.budget = 60;
    assert!(!link.refresh_allowed(start + Duration::from_secs(17)));
    link.delay = 44.;
    assert!(!link.refresh_allowed(start + Duration::from_secs(19)));
    link.delay = 4.;
    assert!(link.refresh_allowed(start + Duration::from_secs(21)));
}

#[test]
fn media_probes_reply_on_both_families() {
    let key = [4; 32];
    let (mut link, port) = Link::bind_media(&key);
    assert_ne!(port, 0);
    let mut probe = Datagram::new(&key, 2);
    let mut response = Datagram::new(&key, 1);
    for addr in ["127.0.0.1:0", "[::1]:0", "127.0.0.1:0"] {
        let socket = UdpSocket::bind(addr).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut target = socket.local_addr().unwrap();
        target.set_port(port);
        probe.transmit(&socket, target, 0, 0, &[]).unwrap();
        for _ in 0..50 {
            link.probes();
            if link
                .peer
                .is_some_and(|p| p.port() == socket.local_addr().unwrap().port())
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut b = [0; 1280];
        let (n, src) = socket.recv_from(&mut b).unwrap();
        assert_eq!(src, target);
        assert!(matches!(response.open(&mut b[..n]), Some((0, _, []))));
        assert_eq!(
            link.socket
                .as_ref()
                .unwrap()
                .local_addr()
                .unwrap()
                .is_ipv6(),
            link.peer.unwrap().is_ipv6()
        );
    }
}

#[test]
fn reliable_first_requires_sustained_pressure_and_respects_backoff() {
    let mut link = Link::new(None, &[0; 32]);
    link.prefer_stream(true);
    link.peer = Some("127.0.0.1:1234".parse().unwrap());
    link.probe();
    let now = Instant::now();
    link.pressure(now);
    link.probes();
    assert!(!link.udp);
    link.pressure(now + Duration::from_millis(110));
    link.probes();
    assert!(!link.udp);
    link.pressure(now + Duration::from_millis(510));
    link.probes();
    assert!(link.udp);
    link.fallback();
    link.pressure(now + Duration::from_millis(650));
    assert!(!link.try_datagrams);
    link.hold = now;
    link.probe();
    link.probes();
    assert!(!link.udp);
}

#[test]
fn amf_ack_cuts_wait_for_encoder_feedback_but_real_loss_does_not() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(75, true);
    l.prefer_stream(true);
    let start = l.changed + Duration::from_secs(1);
    for n in 0..=120 {
        l.pressure(start + Duration::from_millis(n * 16));
    }
    assert_eq!(l.budget, 56);
    l.loss_at(start + Duration::from_millis(1950));
    assert_eq!(l.budget, 42);
    l.pressure(start + Duration::from_millis(2200));
    l.pressure(start + Duration::from_millis(2320));
    assert_eq!(l.budget, 31);
}

#[test]
fn amf_ramp_coalesces_only_with_sustained_headroom() {
    for fast in [true, false] {
        let mut link = Link::new(None, &[0; 32]);
        link.configure(75, true);
        link.prefer_stream(true);
        let now = link.sample_start;
        link.delay = 4.;
        for i in 1..=540 {
            let t = now + Duration::from_micros(i * 16667);
            if fast {
                link.fast_acks += 1;
            }
            link.delivered(t, 156250, link.budget);
            if i == 300 {
                assert_eq!(link.budget, 118);
                assert!(!link.rate_settled(75, t));
            }
        }
        assert_eq!(link.budget, if fast { 160 } else { 118 });
        assert!(link.rate_settled(75, now + Duration::from_secs(9)));
        link.loss_at(now + Duration::from_secs(10));
        assert!(link.rate_settled(160, now + Duration::from_secs(10)));
        link.manual(120);
        assert!(link.rate_settled(75, Instant::now()));
    }
}
