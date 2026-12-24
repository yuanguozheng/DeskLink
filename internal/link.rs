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
    dynamic: bool,
    sample_start: Instant,
    sample_bytes: usize,
    sample_frames: u32,
    pub auto: bool,
    pub udp: bool,
    socket: Option<UdpSocket>,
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
    traffic: crate::traffic::Traffic,
}
impl Link {
    pub fn new(s: Option<UdpSocket>, key: &[u8; 32]) -> Self {
        let now = Instant::now();
        Self {
            budget: 75,
            limit: 75,
            dynamic: false,
            sample_start: now,
            sample_bytes: 0,
            sample_frames: 0,
            auto: true,
            udp: false,
            socket: s,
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
            traffic: crate::traffic::Traffic::new("media_tx_mbps"),
        }
    }
    pub fn manual(&mut self, rate: u8) {
        self.configure(rate, false);
    }
    pub fn configure(&mut self, initial: u8, dynamic: bool) {
        let now = Instant::now();
        self.pacer = Burst::new(now);
        self.budget = initial.clamp(8, 160);
        self.dynamic = dynamic;
        self.limit = if dynamic { 160 } else { self.budget };
        self.changed = now;
        self.good = now;
        self.reset_sample(now);
    }
    fn reset_sample(&mut self, at: Instant) {
        self.sample_start = at;
        self.sample_bytes = 0;
        self.sample_frames = 0;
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
        // Require at least 55 complete acknowledgements/s on the 60 Hz stream.
        let us = elapsed.as_micros() as u64;
        let busy = self.sample_frames as u64 * 1_000_000 >= us * 55
            && self.sample_bytes as u64 * 80 >= us * target_mbps as u64 * 7;
        self.reset_sample(at);
        if at.saturating_duration_since(self.good) >= Duration::from_secs(2)
            && at.saturating_duration_since(self.changed) >= Duration::from_millis(600)
            && self.delay < 30.
        {
            self.backoff = 2;
            self.losses = 0;
            if self.budget < self.limit && (!self.dynamic || busy) {
                self.budget = (self.budget + (self.budget / 8).max(2)).min(self.limit);
                self.changed = at;
            }
        }
    }
    pub fn loss(&mut self) {
        let t = Instant::now();
        self.good = t;
        self.reset_sample(t);
        self.pacer.pause(t);
        if self.changed.elapsed() > Duration::from_millis(220) {
            self.budget = ((self.budget as u16 * 3 / 4) as u8).max(8);
            self.changed = t
        }
        self.losses += 1;
    }
    pub fn fallback(&mut self) {
        self.udp = false;
        self.pacer.pause(Instant::now());
        self.probe = None;
        self.hold = Instant::now() + Duration::from_secs(self.backoff);
        self.backoff = (self.backoff * 2).min(30);
        self.loss()
    }
    pub fn probe_reset(&mut self) {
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
            self.delay = if self.delay == 0. {
                ms
            } else {
                self.delay * 0.8 + ms * 0.2
            };
            if self.delay > 45. || self.id - id >= 4 {
                self.loss()
            } else {
                // Linux HEVC encodes at 60% of the transport budget.
                let goal = if cfg!(target_os = "linux") && f.m.hevc {
                    target("hevc", self.budget)
                } else {
                    self.budget
                };
                self.delivered(at, f.m.size, goal);
            }
        } else if self.id - id >= 8 {
            // ACK already evicted from the repair queue: never treat it as fast.
            self.loss();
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
    fn probes(&mut self) {
        if let Some(s) = &self.socket {
            let mut buf = [0; 1280];
            for _ in 0..32 {
                let Ok((n, peer)) = s.recv_from(&mut buf) else {
                    break;
                };
                let old = self.rx.highest();
                if let Some((0, _, [])) = self.rx.open(&mut buf[..n]) {
                    if self.rx.highest() > old {
                        self.peer = Some(peer);
                        let _ = self.tx.transmit(s, peer, 0, 0, &[]);
                    }
                }
            }
        }
        self.udp = self.auto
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
        f.m.id = self.id;
        f.m.rate = self.budget;
        let h = f.m.pack();
        let now = Instant::now();
        // Carry frame boundaries over SSH. Encrypted fragments may arrive earlier.
        if self.udp && f.m.size <= 512 * 1024 {
            let s = self.socket.as_ref().unwrap();
            let peer = self.peer.unwrap();
            let rate = (f.m.size as u64)
                .div_ceil(400)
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
        if self.history.len() > 8 {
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
