//! Shared frame transport for the X11 and interactive desktop hosts.
use crate::{video::*, wire::*};
use anyhow::Result;
use std::{
    collections::VecDeque,
    net::{SocketAddr, UdpSocket},
    time::{Duration, Instant},
};
pub(crate) const NORMAL_MAX: u8 = 160;
pub const CPU_LAN_MAX: u8 = 240;
const CPU_LAN_STEP: u8 = 176;
// 快速路径每次发送 8 个包。macOS 普通休眠时间可能比整个间隔
// 还长，尤其是发送关键帧期间。细粒度等待只用于快速传输，
// 空闲桌面和普通路径沿用原有调度。
pub(crate) fn pace_until(due: Instant, fast: bool, wait: &mut impl FnMut(Instant)) {
    if !fast {
        wait(due);
        return;
    }
    let left = due.saturating_duration_since(Instant::now());
    if left > Duration::from_micros(150) {
        wait(due - Duration::from_micros(90));
    } else {
        // 即使距离截止时间很近、无需定时休眠，
        // 桌面循环也应有机会处理输入。
        wait(Instant::now());
    }
    while Instant::now() < due {
        std::hint::spin_loop();
    }
}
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
    delivered: crate::parity::Delivery,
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
            delivered: Default::default(),
        }
    }
    fn pause(&mut self, now: Instant) {
        self.revalidate(now, Duration::from_secs(2));
    }
    fn revalidate(&mut self, now: Instant, cooldown: Duration) {
        self.fast = 0;
        self.local = 0;
        self.credit = 0;
        self.delivered = Default::default();
        self.hold = self.hold.max(now + cooldown);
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
    pressure_cut_at: Option<Instant>,
    stream_pressure: Option<Instant>,
    prefer_stream: bool,
    stream_rate: u8,
    fast_acks: u32,
    lan_acks: u32,
    over_frame_acks: u32,
    previous_lan_sample: bool,
    slow_acks: u32,
    try_datagrams: bool,
    pub udp: bool,
    socket: Option<UdpSocket>,
    other_family: Option<UdpSocket>,
    peer: Option<SocketAddr>,
    tx: Datagram,
    rx: Datagram,
    probe: Option<Instant>,
    #[cfg(any(target_os = "macos", test))]
    last_probe_poll: Instant,
    hold: Instant,
    backoff: u64,
    good: Instant,
    changed: Instant,
    id: u32,
    history: VecDeque<(Frame, Instant, Instant, bool)>,
    pub trace: bool,
    pub burst: bool,
    recovery: bool,
    #[cfg(target_os = "macos")]
    alternate: crate::lan::host::Alternate,
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) test_return_gap: Option<std::ops::Range<u32>>,
    #[cfg(any(target_os = "macos", test))]
    progress: crate::lan::Progress,
    #[cfg(any(target_os = "macos", test))]
    return_path: crate::lan::ReturnPath,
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
            pressure_cut_at: None,
            stream_pressure: None,
            prefer_stream: false,
            stream_rate: 0,
            fast_acks: 0,
            lan_acks: 0,
            over_frame_acks: 0,
            previous_lan_sample: false,
            slow_acks: 0,
            try_datagrams: false,
            udp: false,
            socket: s,
            other_family: None,
            peer: None,
            tx: Datagram::new(key, 1),
            rx: Datagram::new(key, 2),
            probe: None,
            #[cfg(any(target_os = "macos", test))]
            last_probe_poll: now,
            hold: now,
            backoff: 2,
            good: now,
            changed: now,
            id: 0,
            history: VecDeque::new(),
            trace: false,
            burst: false,
            recovery: false,
            #[cfg(target_os = "macos")]
            alternate: Default::default(),
            #[cfg(all(test, target_os = "macos"))]
            test_return_gap: None,
            #[cfg(any(target_os = "macos", test))]
            progress: Default::default(),
            #[cfg(any(target_os = "macos", test))]
            return_path: Default::default(),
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
    pub fn prefer_stream(&mut self, enabled: bool, native_cpu_4k: bool) {
        self.pressure_cut_at = None;
        self.prefer_stream = enabled;
        if self.dynamic {
            self.limit = if enabled && native_cpu_4k {
                CPU_LAN_MAX
            } else {
                NORMAL_MAX
            };
            self.budget = self.budget.min(self.limit);
        }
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
        self.pressure_cut_at = None;
        self.budget = initial.clamp(8, NORMAL_MAX);
        self.initial = self.budget;
        self.pressure_since = None;
        self.dynamic = dynamic;
        self.limit = if dynamic { NORMAL_MAX } else { self.budget };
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
        self.lan_acks = 0;
        self.over_frame_acks = 0;
        self.previous_lan_sample = false;
        self.slow_acks = 0;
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
        let constrained = self.limit <= NORMAL_MAX
            && self.prefer_stream
            && self.dynamic
            && !self.udp
            && self.stream_rate < self.budget
            && self.fast_acks * 4 >= self.sample_frames * 3
            && self.delay < 8.
            && bits * 10 >= us * u64::from(self.stream_rate) * 7;
        let busy = smooth && (bits * 10 >= target_bits * 7 || constrained);
        // Native x264 can change rate on the next picture. Only spend extra
        // bits when actual complete-frame ACKs demonstrate LAN headroom.
        let fast_lan = self.limit > NORMAL_MAX
            && !self.udp
            && busy
            && self.delay < 8.
            && self.fast_acks * 4 >= self.sample_frames * 3
            && self.slow_acks == 0;
        // The modest LAN step needs two consecutive busy samples. At
        // least half the frames must sustain 2x the normal ceiling and
        // none may take a full refresh to acknowledge. A codec change,
        // loss or pressure restarts the two-sample check.
        let lan_sample = self.limit > NORMAL_MAX
            && self.budget == NORMAL_MAX
            && !self.udp
            && smooth
            && bits * 5 >= target_bits * 4
            && self.delay < 9.
            && self.over_frame_acks == 0
            && at.saturating_duration_since(self.good) >= Duration::from_secs(4)
            && self.lan_acks * 2 >= self.sample_frames
            && self.slow_acks * 8 <= self.sample_frames;
        let lan_step = self.previous_lan_sample && lan_sample;
        if self.budget > NORMAL_MAX
            && (self.udp || self.slow_acks * 4 >= self.sample_frames || self.over_frame_acks >= 2)
        {
            self.budget = NORMAL_MAX;
            self.changed = at;
            self.good = at;
            self.reset_sample(at);
            return;
        }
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
        self.previous_lan_sample = lan_sample;
        if at.saturating_duration_since(self.good) >= Duration::from_secs(2)
            && at.saturating_duration_since(self.changed) >= Duration::from_millis(600)
            && self.delay < 30.
        {
            self.backoff = 2;
            self.losses = 0;
            let cap = if recovering {
                self.initial
            } else if fast_lan {
                self.limit
            } else if lan_step {
                CPU_LAN_STEP
            } else {
                self.limit.min(NORMAL_MAX)
            };
            if self.budget < cap && (!self.dynamic || busy || recovering) {
                let step = if fast_lan || lan_step {
                    self.budget / 2
                } else {
                    self.budget / 8
                };
                self.budget = self.budget.saturating_add(step.max(2)).min(cap);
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
            self.budget = ((self.budget as u16 * 3 / 4) as u8).clamp(8, NORMAL_MAX);
            self.changed = t
        } else if self.budget > NORMAL_MAX {
            self.budget = NORMAL_MAX;
            self.changed = t;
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
        if self.udp && self.burst && self.recovery {
            // UDP 画面仍按时到达时，TCP 回执可能成批延迟。
            // 先清空加速额度，随后只有新的完整 UDP 帧
            // 才能重新累积额度。
            // 持续拥塞和实际丢帧仍执行完整退避。
            self.pacer.revalidate(at, Duration::from_millis(100));
        } else {
            self.pacer.pause(at);
        }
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
            // VideoToolbox 每 250 ms 才能接收一次调整。允许新设置通过
            // 已排队的画面，并观察一个完整的交付窗口。Loss 仍独立处理。
            let settle = if self.prefer_stream {
                Duration::from_secs(2)
            } else if self.udp && self.recovery && self.burst {
                Duration::from_millis(800)
            } else {
                Duration::ZERO
            };
            if self
                .pressure_cut_at
                .is_some_and(|cut| at.saturating_duration_since(cut) < settle)
            {
                return;
            }
            let old = self.budget;
            self.loss_at(at);
            if !settle.is_zero() && old != self.budget {
                self.pressure_cut_at = Some(at);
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
        #[cfg(any(target_os = "macos", test))]
        {
            self.progress = Default::default();
        }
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
        // Mac 的帧和 ACK 共用发送队列。大帧限速时，处理 ACK 前可能又发了
        // 几帧。只有回执到达时已发出的帧才属于网络积压，不能用处理时间推算。
        let mut lag = self.id - id;
        if self.udp && self.recovery && self.burst && lag > 0 {
            let newer = self
                .history
                .iter()
                .rev()
                .take_while(|(frame, sent, ..)| frame.m.id > id && *sent > at)
                .count();
            lag = lag.saturating_sub(newer as u32);
        }
        self.peak_lag = self.peak_lag.max(lag);
        self.awaiting_ack = (id < self.id).then_some(at);
        // 路径停顿后成批到达的 TCP 回执不能用来估计吞吐量。
        // 仅当新到达的完整 UDP 画面独立证明媒体已超过此序号时，
        // 才忽略这次延迟样本。
        #[cfg(any(target_os = "macos", test))]
        if self.recovery
            && self.udp
            && self.burst
            && lag >= 2
            && self.progress.covers(id, self.id, at)
        {
            if self.trace {
                eprintln!("media_feedback delayed_id={id} sent={}", self.id);
            }
            return;
        }
        if let Some((f, sent, done, datagram)) = self.history.iter().find(|(f, ..)| f.m.id == id) {
            // 路由切换会重发旧帧并重记发送时刻。原发送的回执不能为新路由提速。
            if at < *sent {
                return;
            }
            // 即使 UDP 已开启，特大的关键帧也可能走 TCP。
            // 这类帧的传输时间不参与数据报发送间隔的估计。
            if self.burst && self.udp && *datagram {
                let residual = at.duration_since(*done);
                if self.recovery {
                    if at >= self.pacer.hold {
                        self.pacer.delivered.observe(at, residual, f.m.size);
                    }
                } else {
                    self.pacer.feedback(at, residual);
                }
            }
            let elapsed = at.duration_since(*sent);
            if self.trace {
                let line = format!(
                    "path_tx id={id} host_us={} ack_us={} bytes={} send_us={} return_us={} queue_us={} udp={}",
                    sent.duration_since(f.arrived).as_micros(),
                    elapsed.as_micros(),
                    f.m.size,
                    done.saturating_duration_since(*sent).as_micros(),
                    at.saturating_duration_since(*done).as_micros(),
                    at.elapsed().as_micros(),
                    *datagram as u8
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
            if (ms > 45. && self.delay > 45.) || lag >= if f.m.high_refresh { 8 } else { 4 } {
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
                // Include encryption, transmission and receipt of a whole
                // picture. A short ping or a fast NIC alone cannot qualify.
                let threshold = if self.limit > NORMAL_MAX {
                    (u128::from(self.budget) * 3).max(400)
                } else {
                    u128::from(self.budget) * 2
                };
                if self.prefer_stream && !self.udp && !elapsed.is_zero() {
                    let bits = f.m.size as u128 * 8;
                    let us = elapsed.as_micros().max(1);
                    self.fast_acks += u32::from(bits >= us * threshold);
                    if self.limit > NORMAL_MAX && self.budget == NORMAL_MAX {
                        self.lan_acks += u32::from(bits >= us * 2 * u128::from(NORMAL_MAX));
                    }
                }
                self.over_frame_acks += u32::from(ms >= 1000. / 60.);
                self.slow_acks += u32::from(ms >= 12.);
                self.delivered(at, f.m.size, goal);
            }
        } else if lag >= if self.high_refresh { 16 } else { 8 } {
            // ACK already evicted from the repair queue: never treat it as fast.
            self.pressure(at);
        }
    }
    pub fn repair(&mut self, out: &Output, id: u32, indices: Vec<u16>) -> Result<()> {
        if indices.is_empty() || indices.len() > 256 {
            return Ok(());
        }
        if let Some((f, _, _, datagram)) = self.history.iter().find(|(f, ..)| f.m.id == id) {
            // 分路传输时，NACK 可能早于最后几个 Wi-Fi 分片到达。
            // 无法恢复的整帧由接收方通过 Loss 报告。
            // 少数分片延迟不应使下一组画面转入阻塞的 TCP。
            let selective = self.recovery && self.burst && *datagram;
            if selective {
                self.pacer.delivered.repair_requested();
            } else {
                self.pacer.pause(Instant::now());
            }
            self.traffic.add(repair_batch(out, id, &f.data, &indices)?);
            if self.dynamic {
                self.good = Instant::now();
                self.reset_sample(self.good);
            }
            if selective {
                return Ok(());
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
    #[cfg(any(target_os = "macos", test))]
    fn progress_peer(&self, peer: SocketAddr, now: Instant) -> bool {
        // 只接受当前会话内仍在有效期的已验证端点，登记和挑战本身不算收帧。
        self.peer
            .is_some_and(|primary| peer == primary || self.return_path.active(now) == Some(peer))
    }
    // 静止桌面可以隔 400 ms 才发下一帧。等新帧再收 UDP，
    // 会错过 50 ms 的整帧反馈和 100 ms 的备用端点应答。
    // 与发送线程共用一个时钟，连续 60 fps 时由逐帧轮询重置期限。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn poll_idle_path(&mut self, timeout: Duration) -> Duration {
        const INTERVAL: Duration = Duration::from_millis(18);
        if !self.udp || !self.auto || !self.recovery || !self.burst || self.peer.is_none() {
            return timeout;
        }
        let elapsed = self.last_probe_poll.elapsed();
        if elapsed < INTERVAL {
            return timeout.min(INTERVAL - elapsed);
        }
        // 空闲时只收发已协商的探测消息。模式选择、退避和重发仍由下一帧处理。
        self.drain_probes();
        timeout.min(INTERVAL)
    }
    fn drain_probes(&mut self) {
        #[cfg(any(target_os = "macos", test))]
        {
            self.last_probe_poll = Instant::now();
        }
        let mut swap = false;
        for (alternate, s) in [(false, &self.socket), (true, &self.other_family)] {
            let Some(s) = s else { continue };
            let mut buf = [0; 1280];
            for _ in 0..32 {
                let Ok((n, peer)) = s.recv_from(&mut buf) else {
                    break;
                };
                // 隔离码流测试只丢弃本进程主路径的返回包。视频、备用回程和系统路由不变。
                #[cfg(all(test, target_os = "macos"))]
                if self.peer == Some(peer)
                    && self
                        .test_return_gap
                        .as_ref()
                        .is_some_and(|r| r.contains(&self.id))
                {
                    continue;
                }
                let old = self.rx.highest();
                let Some((0, feature, data)) = self.rx.open(&mut buf[..n]) else {
                    continue;
                };
                if self.rx.highest() <= old {
                    continue;
                }
                #[cfg(target_os = "macos")]
                if feature == crate::lan::RESERVE {
                    // 只能登记由当前会话主动发来的备用端点。主机的网段限制、
                    // 原 ULA 地址及双向随机挑战都要生效，不能靠登记切换主路径。
                    if self.auto
                        && self.recovery
                        && self.burst
                        && data == [1]
                        && self.alternate.may_reply(peer)
                        && self.return_path.reserve(peer, self.peer)
                        && self.udp
                    {
                        if let Ok(nonce) = random::<8>() {
                            if let Some(backup) = self.return_path.query(nonce, Instant::now()) {
                                let _ = self.tx.transmit(s, backup, 0, crate::lan::REJOIN, &nonce);
                            }
                        }
                    }
                    continue;
                }
                #[cfg(target_os = "macos")]
                if feature == crate::lan::REJOIN {
                    if self.auto && self.recovery && self.udp && self.burst {
                        let now = Instant::now();
                        let was = self.return_path.active(now);
                        if self.return_path.confirm(peer, data, now) && was.is_none() && self.trace
                        {
                            eprintln!("media_path udp=dual id={}", self.id);
                        }
                    }
                    continue;
                }
                #[cfg(any(target_os = "macos", test))]
                if feature == crate::lan::RECEIVED {
                    let now = Instant::now();
                    if self.auto
                        && self.recovery
                        && self.burst
                        && self.udp
                        && self.progress_peer(peer, now)
                        && data.len() == 4
                    {
                        let id = be32(data);
                        // 低频探测可能丢失，整帧回执也能证明现有双向路径仍畅通。
                        // 仅接受本次发送后 50 ms 内到达的新进度，避免排队的旧包续期。
                        // 不切换地址、不启动 UDP，也不改变可靠流的会话超时或退避。
                        let fresh = self.history.iter().rev().take(3).find(|(f, _, end, udp)| {
                            *udp && f.m.id == id
                                && now.saturating_duration_since(*end) <= Duration::from_millis(50)
                        });
                        if let Some((frame, ..)) =
                            fresh.filter(|_| self.progress.record(id, self.id, now))
                        {
                            if self.budget >= 40
                                && now >= self.pacer.hold
                                && self.return_path.active(now).is_some()
                            {
                                self.pacer.delivered.confirm_progress(now, frame.m.size);
                            }
                            if self.trace
                                && self.peer != Some(peer)
                                && self.probe.is_some_and(|t| {
                                    now.saturating_duration_since(t) >= Duration::from_millis(250)
                                })
                            {
                                eprintln!("media_feedback backup_id={id} sent={}", self.id);
                            }
                            #[cfg(all(test, target_os = "macos"))]
                            if self.test_return_gap.is_some() && self.peer != Some(peer) {
                                eprintln!("fixture_progress id={id} sent={}", self.id);
                            }
                            self.probe = Some(now);
                        }
                    }
                    continue;
                }
                // 在双向验证通过后，避免可靠控制流的短暂重传
                // 打断正在正常传输的视频。
                // 这条路径不能开启 UDP、缩短退避或延长会话。
                #[cfg(target_os = "macos")]
                if feature == crate::lan::ECHO {
                    if self.auto
                        && self.udp
                        && self.peer == Some(peer)
                        && self.alternate.echo.is_some_and(|(nonce, at)| {
                            data == nonce && at.elapsed() < Duration::from_millis(600)
                        })
                    {
                        self.probe = Some(Instant::now());
                        self.alternate.echo = None;
                    }
                    continue;
                }
                #[cfg(target_os = "macos")]
                if feature == crate::lan::CHECK {
                    // 只有后续正常探测通过后才能选中该路由。
                    if self.recovery
                        && data.len() == 12
                        && (self.udp
                            && self.id > be32(&data[8..])
                            && self.id > self.last_ack
                            && self.history.back().is_some_and(|f| f.3)
                            || Instant::now() < self.hold)
                        && self.alternate.may_reply(peer)
                    {
                        self.alternate.checked = Some((peer, Instant::now()));
                        let _ = self.tx.transmit(s, peer, 0, crate::lan::REPLY, data);
                    }
                    continue;
                }
                if !data.is_empty() {
                    continue;
                }
                #[cfg(target_os = "macos")]
                if self.peer != Some(peer)
                    && feature == crate::parity::PROBE
                    && self.alternate.checked.is_some_and(|(other, at)| {
                        other == peer && at.elapsed() < Duration::from_millis(300)
                    })
                {
                    self.return_path = crate::lan::ReturnPath::from_primary(self.peer);
                    self.alternate.checked = None;
                    self.alternate.replay = true;
                } else if self.peer != Some(peer) {
                    self.return_path = Default::default();
                }
                swap = alternate;
                #[cfg(any(target_os = "macos", test))]
                if self.peer != Some(peer) {
                    self.progress = Default::default();
                }
                self.peer = Some(peer);
                self.recovery = cfg!(target_os = "macos") && feature == crate::parity::PROBE;
                let _ = self.tx.transmit(s, peer, 0, 0, &[]);
                #[cfg(target_os = "macos")]
                if self.recovery && self.burst {
                    if self.udp {
                        if let Ok(nonce) = random::<8>() {
                            self.alternate.echo = Some((nonce, Instant::now()));
                            let _ = self.tx.transmit(s, peer, 0, crate::lan::ECHO, &nonce);
                            if let Ok(challenge) = random::<8>() {
                                if let Some(original) =
                                    self.return_path.query(challenge, Instant::now())
                                {
                                    let original_socket = if alternate {
                                        &self.socket
                                    } else {
                                        &self.other_family
                                    };
                                    let _ = self.tx.transmit(
                                        original_socket.as_ref().unwrap_or(s),
                                        original,
                                        0,
                                        crate::lan::REJOIN,
                                        &challenge,
                                    );
                                }
                            }
                        }
                    }
                    if let Some(hint) = self.alternate.offer(peer) {
                        let _ = self.tx.transmit(s, peer, 0, crate::lan::OFFER, &hint);
                    }
                }
            }
        }
        if swap {
            std::mem::swap(&mut self.socket, &mut self.other_family);
        }
    }
    fn probes(&mut self) {
        self.drain_probes();
        let probed = self
            .probe
            .is_some_and(|t| t.elapsed() < Duration::from_millis(950));
        if self.trace && self.udp && !probed {
            eprintln!(
                "media_path udp=expired id={} ack={} probe_age_ms={} frame_age_ms={}",
                self.id,
                self.last_ack,
                self.probe.map_or(0, |t| t.elapsed().as_millis()),
                self.history.back().map_or(0, |f| f.2.elapsed().as_millis())
            );
        }
        self.udp = self.auto
            && (!self.prefer_stream || self.try_datagrams)
            && probed
            && self.peer.is_some()
            && Instant::now() >= self.hold;
        if self.udp {
            self.budget = self.budget.min(NORMAL_MAX);
        }
    }
    // 桌面从零星小更新切回滚动时，高速额度尚未重新建立。只有在最近走过
    // 高速双路、可靠回执及时且无积压时，才把第一张预计需超过 20 ms 的
    // 画面交给已有可靠通道。后续画面继续按 UDP 状态选路，保留速率保护。
    #[cfg(any(target_os = "macos", test))]
    fn first_large_update(&self, now: Instant, size: usize) -> bool {
        self.udp
            && self.auto
            && self.recovery
            && self.burst
            && self.budget >= 40
            && size >= (usize::from(self.budget) * 2_500).max(256 * 1024)
            && now >= self.pacer.hold
            && self.delay > 0.
            && self.delay < 5.
            && self.last_ack.checked_add(1) == Some(self.id)
            && self.return_path.recent_fast(now)
            && self.history.len() >= 4
            && self
                .history
                .iter()
                .rev()
                .take(4)
                .all(|(frame, _, sent, udp)| {
                    *udp && frame.m.size < crate::parity::SUBSTANTIAL_BYTES
                        && now.saturating_duration_since(*sent) <= Duration::from_secs(2)
                })
    }
    fn fast_recovery(&self, now: Instant) -> bool {
        self.udp
            && self.recovery
            && self.burst
            && self.budget >= 40
            && now >= self.pacer.hold
            && self.pacer.delivered.ready(now)
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn longer_interval(&self) -> bool {
        self.udp && self.recovery && self.burst
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_pause_burst(&mut self) {
        // 仅合成码流对照使用。保留真实的链路验证、帧回执和重传。
        self.pacer
            .revalidate(Instant::now(), Duration::from_millis(150));
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn last_path(&self) -> (bool, bool) {
        self.history
            .back()
            .map_or((false, false), |(_, begin, _, udp)| {
                (*udp, *udp && self.fast_recovery(*begin))
            })
    }
    fn send_datagrams(
        &mut self,
        f: &Frame,
        now: Instant,
        rate: u64,
        fast: bool,
        wait: &mut impl FnMut(Instant),
    ) -> bool {
        let s = self.socket.as_ref().unwrap();
        let peer = self.peer.unwrap();
        let mut failed = false;
        let group = if fast { 8 } else { 4 };
        // 备路只复制已验证端点的视频。发包节奏、码率和分组仍由反馈决定。
        #[cfg(target_os = "macos")]
        let mirror = self.return_path.mirror(now, fast, f.m.size).filter(|&ip| {
            self.auto && self.recovery && self.burst && self.budget >= 40 && ip != peer
        });
        let mut logged = false;
        let mut send_media =
            |tx: &mut Datagram, traffic: &mut crate::traffic::Traffic, index, data: &[u8]| {
                #[cfg(target_os = "macos")]
                if let Some(ip) = mirror {
                    let other = self.other_family.as_ref().unwrap_or(s);
                    let sent = if data.len() > CHUNK {
                        tx.mirrored_batch((s, peer), (other, ip), f.m.id, index, data)
                    } else {
                        tx.mirrored((s, peer), (other, ip), f.m.id, index, data)
                    };
                    traffic.add(sent.bytes());
                    let covered = sent.covered();
                    if self.trace
                        && (!logged || !covered)
                        && (sent.primary.is_err() || sent.backup.is_err())
                    {
                        let code = |r: &std::io::Result<usize>| {
                            r.as_ref()
                                .err()
                                .map_or(0, |e| e.raw_os_error().unwrap_or(-1))
                        };
                        eprintln!(
                            "media_send id={} index={index} primary={} backup={} covered={}",
                            f.m.id,
                            code(&sent.primary),
                            code(&sent.backup),
                            covered as u8
                        );
                        logged = true;
                    }
                    return covered;
                }
                match tx.transmit(s, peer, f.m.id, index, data) {
                    Ok(n) => {
                        traffic.add(n);
                        true
                    }
                    Err(e) => {
                        if self.trace && !logged {
                            eprintln!(
                                "media_send id={} index={index} primary={} covered=0",
                                f.m.id,
                                e.raw_os_error().unwrap_or(-1)
                            );
                            logged = true;
                        }
                        false
                    }
                }
            };
        'groups: for (number, packets) in f.data.chunks(group * CHUNK).enumerate() {
            let i = number * group;
            if i > 0 {
                let due = Duration::from_micros((i * CHUNK * 8) as u64 / rate);
                pace_until(now + due, fast, wait);
            }
            if !fast && self.burst && self.budget >= 40 {
                let size = packets.len();
                let bytes = size + size.div_ceil(CHUNK) * DATAGRAM_OVERHEAD;
                while let Some(delay) = self.pacer.gate(Instant::now(), bytes, self.budget) {
                    wait(Instant::now() + delay);
                }
            }
            // 大帧双路传输时，每组只在进入内核时合并提交。分组之间仍处理输入。
            #[cfg(target_os = "macos")]
            let step = if mirror.is_some() && f.m.size > 512 * 1024 {
                group
            } else {
                1
            };
            #[cfg(not(target_os = "macos"))]
            let step = 1;
            for (j, chunk) in packets.chunks(step * CHUNK).enumerate() {
                if !send_media(
                    &mut self.tx,
                    &mut self.traffic,
                    (i + j * step) as u16,
                    chunk,
                ) {
                    failed = true;
                    break 'groups;
                }
            }
        }
        if fast && !failed {
            let n = f.m.size.div_ceil(CHUNK);
            let stripes = crate::parity::stripes(n);
            for i in 0..stripes {
                if (n + i) % group == 0 {
                    pace_until(
                        now + Duration::from_micros(((n + i) * CHUNK * 8) as u64 / rate),
                        true,
                        wait,
                    );
                }
                let bytes = crate::parity::encode(&f.data, i, stripes);
                match self
                    .tx
                    .transmit(s, peer, f.m.id, crate::parity::PARITY + i as u16, &bytes)
                {
                    Ok(sent) => self.traffic.add(sent),
                    Err(e) => {
                        // 原始分片均已提交。缺少冗余校验包不能证明原帧发送失败。
                        // 实际丢失仍由接收端的修复请求和超时判定。
                        if self.trace {
                            eprintln!(
                                "media_parity id={} stripe={i} errno={}",
                                f.m.id,
                                e.raw_os_error().unwrap_or(-1)
                            );
                        }
                        break;
                    }
                }
            }
        }
        // 数据发送成功后才可预告。即使发生重放，
        // 匹配的可靠流通知也只发送一次。
        if !failed && self.recovery && self.burst {
            send_media(
                &mut self.tx,
                &mut self.traffic,
                crate::parity::HEADER,
                &f.m.pack(),
            );
        }
        !failed
    }

    // 链路中断时，可靠流通知同样可能受到重传阻塞。
    // 只在已验证的第二条路径修复连续未完成的画面。
    // 不将控制事件或可靠流帧重新入队。
    #[cfg(any(target_os = "macos", test))]
    fn resume_datagrams(&mut self, wait: &mut impl FnMut(Instant)) {
        if !self.udp || !self.recovery || !self.burst || self.last_ack == 0 {
            return;
        }
        let mut start = self.history.len();
        let mut total = 0;
        for (frame, _, _, udp) in self.history.iter().rev() {
            if frame.m.id <= self.last_ack {
                break;
            }
            total += frame.m.size;
            if !udp || total > crate::parity::MAX_FRAME {
                return;
            }
            start -= 1;
        }
        if self.id - self.last_ack != (self.history.len() - start) as u32 {
            return;
        }
        let mut recent = std::mem::take(&mut self.history);
        let rate = (u64::from(self.budget) * 4).min(340);
        for (frame, begin, end, _) in recent.iter_mut().skip(start) {
            *begin = Instant::now();
            if !self.send_datagrams(frame, *begin, rate, true, wait) {
                break;
            }
            *end = Instant::now();
        }
        self.history = recent;
        self.pacer = Burst::new(Instant::now());
        if self.trace {
            eprintln!(
                "media_recover count={} bytes={total}",
                self.history.len() - start
            );
        }
    }
    pub fn send_frame(
        &mut self,
        out: &Output,
        mut f: Frame,
        mut wait: impl FnMut(Instant),
    ) -> Result<()> {
        self.probes();
        #[cfg(target_os = "macos")]
        if std::mem::take(&mut self.alternate.replay) {
            self.resume_datagrams(&mut wait);
        }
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
        // 增加带宽前先验证实际回程。回执或修复停顿时，
        // Burst 自动暂停加速。
        let fast = self.fast_recovery(now);
        let max_udp = if fast {
            crate::parity::MAX_FRAME
        } else {
            512 * 1024
        };
        #[cfg(any(target_os = "macos", test))]
        let max_udp = if !fast && f.m.size <= max_udp && self.first_large_update(now, f.m.size) {
            0
        } else {
            max_udp
        };
        if self.udp && f.m.size <= max_udp {
            let rate = (f.m.size as u64)
                .div_ceil(if self.high_refresh { 200 } else { 400 })
                .clamp(self.budget as u64 / 2, self.budget as u64 * 11 / 10);
            let rate = if fast {
                self.pacer.delivered.rate(self.budget, f.m.size)
            } else if self.burst {
                self.pacer.rate(now, f.m.size, self.budget, rate)
            } else {
                rate
            };
            if !self.send_datagrams(&f, now, rate, fast, &mut wait) {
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
        let datagram = self.udp && f.m.size <= max_udp;
        self.history.push_back((f, now, done, datagram));
        while self.history.len() > if self.high_refresh { 16 } else { 8 } {
            self.history.pop_front();
        }
        Ok(())
    }
}
#[test]
fn first_large_update_requires_a_recently_proven_lan_and_timely_acks() {
    let mut link = Link::new(None, &[0; 32]);
    let t = Instant::now();
    let now = t + Duration::from_secs(30);
    link.auto = true;
    link.udp = true;
    link.burst = true;
    link.recovery = true;
    link.budget = 75;
    link.id = 5;
    link.last_ack = 4;
    link.delay = 1.0;
    for id in 1..=4u32 {
        let mut h = [0u8; 14];
        h[..4].copy_from_slice(&id.to_be_bytes());
        h[7] = 32;
        h[9] = 16;
        h[11] = 16;
        let frame = Frame {
            m: Meta::parse(&h).unwrap(),
            data: vec![0; 32],
            arrived: now,
        };
        link.history.push_back((frame, now, now, true));
    }
    let peer = "[fd00::a]:6000".parse().unwrap();
    link.return_path = crate::lan::ReturnPath::from_primary(Some(peer));
    const PAGE: usize = 510 * 1024;
    link.return_path.query([1; 8], t);
    assert!(link.return_path.confirm(peer, &[1; 8], t));
    assert!(!link.first_large_update(t, PAGE));
    assert_eq!(link.return_path.mirror(t, true, PAGE), Some(peer));
    assert!(!link.first_large_update(now, PAGE));
    link.return_path.query([2; 8], now);
    assert!(link.return_path.confirm(peer, &[2; 8], now));
    assert!(link.first_large_update(now, PAGE));
    assert!(!link.first_large_update(now, 255 * 1024));
    link.budget = 160;
    assert!(!link.first_large_update(now, 300 * 1024));
    assert!(link.first_large_update(now, PAGE));
    link.budget = 39;
    assert!(!link.first_large_update(now, PAGE));
    link.budget = 75;
    link.last_ack = 3;
    assert!(!link.first_large_update(now, PAGE));
    link.last_ack = 4;
    link.delay = 5.;
    assert!(!link.first_large_update(now, PAGE));
    link.delay = 1.;
    link.history.back_mut().unwrap().3 = false;
    assert!(!link.first_large_update(now, PAGE));
    link.history.back_mut().unwrap().3 = true;
    link.history.back_mut().unwrap().0.m.size = crate::parity::SUBSTANTIAL_BYTES;
    assert!(!link.first_large_update(now, PAGE));
    link.history.back_mut().unwrap().0.m.size = 32;
    assert!(link.first_large_update(now, PAGE));
    link.pacer.pause(now);
    assert!(!link.first_large_update(now, PAGE));
    assert!(!link
        .return_path
        .recent_fast(now + Duration::from_millis(700)));
    let stale = t + Duration::from_secs(60);
    link.return_path.query([3; 8], stale);
    assert!(link.return_path.confirm(peer, &[3; 8], stale));
    assert!(!link.return_path.recent_fast(stale));
}

#[test]
fn route_recovery_replays_only_missing_udp_pictures_and_their_headers() {
    let key = [9; 32];
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    let recv = UdpSocket::bind("127.0.0.1:0").unwrap();
    recv.set_read_timeout(Some(Duration::from_millis(80)))
        .unwrap();
    let mut link = Link::new(Some(s), &key);
    link.peer = Some(recv.local_addr().unwrap());
    link.recovery = true;
    link.burst = true;
    link.udp = true;
    link.id = 4;
    link.last_ack = 2;
    for id in 1..=4u32 {
        let mut h = [0u8; 14];
        h[..4].copy_from_slice(&id.to_be_bytes());
        h[7] = 32;
        h[9] = 16;
        h[11] = 16;
        let t = Instant::now();
        let frame = Frame {
            m: Meta::parse(&h).unwrap(),
            data: vec![id as u8; 32],
            arrived: t,
        };
        link.history.push_back((frame, t, t, id != 1));
    }
    link.resume_datagrams(&mut |_| {});
    let mut rx = Datagram::new(&key, 1);
    let mut buf = [0; 1280];
    for id in 3..=4 {
        let n = recv.recv(&mut buf).unwrap();
        assert_eq!(
            rx.open(&mut buf[..n]),
            Some((id, 0, [id as u8; 32].as_slice()))
        );
        let n = recv.recv(&mut buf).unwrap();
        let h = link.history[id as usize - 1].0.m.pack();
        assert_eq!(
            rx.open(&mut buf[..n]),
            Some((id, crate::parity::HEADER, h.as_slice()))
        );
    }
    link.history[2].3 = false;
    link.resume_datagrams(&mut |_| {});
    recv.set_nonblocking(true).unwrap();
    assert_eq!(
        recv.recv(&mut buf).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!((link.history.len(), link.last_ack, link.id), (4, 2, 4));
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
            false,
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
fn return_progress_requires_the_exact_recently_confirmed_endpoint() {
    let mut link = Link::new(None, &[0; 32]);
    let primary = "[fd00::1]:5321".parse().unwrap();
    let spare = "192.168.2.15:6543".parse().unwrap();
    let other = "192.168.2.15:6789".parse().unwrap();
    let t = Instant::now();
    link.peer = Some(primary);
    assert!(link.progress_peer(primary, t));
    assert!(link.return_path.reserve(spare, link.peer));
    assert_eq!(link.return_path.query([1; 8], t), Some(spare));
    assert!(!link.progress_peer(spare, t));
    assert!(link.return_path.confirm(spare, &[1; 8], t));
    assert!(!link.progress_peer(other, t));
    assert!(link.progress_peer(spare, t + Duration::from_millis(699)));
    assert!(!link.progress_peer(spare, t + Duration::from_millis(700)));
    assert!(link.progress_peer(primary, t + Duration::from_secs(2)));
    assert_eq!(link.peer, Some(primary));
    assert!(link.probe.is_none() && link.last_ack == 0);
    link.peer = None;
    assert!(!link.progress_peer(spare, t));
}
#[test]
fn idle_path_polls_fresh_feedback_without_sending_a_frame_or_extending_the_session() {
    let key = [7; 32];
    let host = UdpSocket::bind("127.0.0.1:0").unwrap();
    host.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let dst = host.local_addr().unwrap();
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut tx = Datagram::new(&key, 2);
    let mut link = Link::new(Some(host), &key);
    let ordinary = Duration::from_millis(100);
    assert_eq!(link.poll_idle_path(ordinary), ordinary);
    link.peer = Some(peer.local_addr().unwrap());
    link.burst = true;
    link.recovery = true;
    assert_eq!(link.poll_idle_path(ordinary), ordinary);
    link.udp = true;
    let expired = Instant::now() - Duration::from_secs(9);
    link.awaiting_ack = Some(expired);
    link.probe = Some(expired);
    link.id = 1;
    let mut header = [0; 14];
    header[3] = 1;
    header[7] = 32;
    header[9] = 16;
    header[11] = 16;
    let frame = Frame {
        m: Meta::parse(&header).unwrap(),
        data: vec![0; 32],
        arrived: Instant::now(),
    };
    tx.transmit(&peer, dst, 0, crate::lan::RECEIVED, &1u32.to_be_bytes())
        .unwrap();
    let socket = link.socket.as_ref().unwrap();
    socket.peek_from(&mut [0; 1280]).unwrap();
    socket.set_nonblocking(true).unwrap();
    let now = Instant::now();
    link.history.push_back((frame, now, now, true));
    link.last_probe_poll = expired;
    assert_eq!(link.poll_idle_path(ordinary), Duration::from_millis(18));
    assert!(link.probe.unwrap() >= now);
    assert!(link.poll_idle_path(Duration::from_millis(4)) <= Duration::from_millis(4));
    assert!(link.feedback_expired(Instant::now()));
    assert_eq!((link.id, link.last_ack, link.udp), (1, 0, true));
    link.fallback();
    assert_eq!(link.poll_idle_path(ordinary), ordinary);
}

#[test]
fn fresh_intact_udp_can_bridge_a_missed_probe_only_on_the_active_route() {
    let key = [31; 32];
    let host = UdpSocket::bind("127.0.0.1:0").unwrap();
    // 回环数据报在 macOS 上也可能异步递交。等到可读后再模拟一次逐帧轮询。
    host.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let poll = |link: &mut Link| {
        let socket = link.socket.as_ref().unwrap();
        socket.set_nonblocking(false).unwrap();
        socket.peek_from(&mut [0; 1280]).unwrap();
        socket.set_nonblocking(true).unwrap();
        let before = link.rx.highest();
        link.probes();
        assert!(link.rx.highest() > before);
    };
    let dst = host.local_addr().unwrap();
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut tx = Datagram::new(&key, 2);
    let mut link = Link::new(Some(host), &key);
    link.peer = Some(client.local_addr().unwrap());
    link.udp = true;
    link.burst = true;
    link.recovery = true;
    // 模拟帧已完整到达、低频探测丢失。会话仍然只由可靠流续期。
    let expired = Instant::now() - Duration::from_secs(1);
    link.awaiting_ack = Some(expired);
    for (id, socket, udp, stale, keep) in [
        (1u32, &client, true, false, true),
        (1, &client, true, false, false),
        (2, &other, true, false, false),
        (3, &client, false, false, false),
        (4, &client, true, true, false),
    ] {
        let mut h = [0u8; 14];
        h[..4].copy_from_slice(&id.to_be_bytes());
        h[7] = 32;
        h[9] = 16;
        h[11] = 16;
        let t = if stale { expired } else { Instant::now() };
        let frame = Frame {
            m: Meta::parse(&h).unwrap(),
            data: vec![0; 32],
            arrived: t,
        };
        link.udp = true;
        link.id = id;
        link.probe = Some(expired);
        link.history.push_back((frame, t, t, udp));
        tx.transmit(socket, dst, 0, crate::lan::RECEIVED, &id.to_be_bytes())
            .unwrap();
        poll(&mut link);
        assert_eq!(link.udp, keep, "id={id} expected_udp={keep}");
        assert_eq!(link.last_ack, 0);
        assert_eq!(link.awaiting_ack, Some(expired));
    }
    link.fallback();
    let hold = link.hold;
    tx.transmit(&client, dst, 0, crate::lan::RECEIVED, &4u32.to_be_bytes())
        .unwrap();
    poll(&mut link);
    assert!(!link.udp && link.probe.is_none());
    assert_eq!(hold, link.hold);
}
#[test]
fn queued_receipts_count_only_frames_in_flight_at_receipt() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(160, true);
    l.udp = true;
    l.burst = true;
    l.recovery = true;
    let start = l.changed + Duration::from_secs(1);
    // 每帧在受限的发送器中耗时 20 ms，3 ms 后对端已确认。
    // 即使发送线程比反馈线程落后 6 帧，网络也只有一帧在途。
    let mut tick = |id: u32| {
        let at = start + Duration::from_millis(20 * u64::from(id));
        let m = Meta {
            id,
            size: 440_000,
            w: 3840,
            h: 2160,
            key: false,
            hevc: true,
            high_refresh: false,
            rate: 160,
        };
        l.id = id;
        l.history.push_back((
            Frame {
                m,
                data: Vec::new(),
                arrived: at,
            },
            at,
            at + Duration::from_millis(20),
            true,
        ));
        if id > 6 {
            let ack = at - Duration::from_millis(97);
            l.progress.record(id - 1, id, at);
            l.ack(id - 6, ack);
        }
        if l.history.len() > 8 {
            l.history.pop_front();
        }
    };
    for i in 1..=40 {
        tick(i);
    }
    assert_eq!(l.budget, 160);
    assert!(l.fast_recovery(start + Duration::from_millis(820)));
    assert_eq!(l.take_pressure_stats(), (1, 23., 0));
}

#[test]
fn datagram_pressure_waits_for_new_video_but_does_not_mask_real_loss() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(160, true);
    l.udp = true;
    l.burst = true;
    l.recovery = true;
    let t = l.changed + Duration::from_secs(1);
    for i in 0..=8 {
        l.pressure(t + Duration::from_millis(i * 100));
    }
    assert_eq!(l.budget, 120);
    l.pressure(t + Duration::from_millis(900));
    assert_eq!(l.budget, 90);
    l.loss_at(t + Duration::from_millis(1160));
    assert_eq!(l.budget, 67);
    assert_eq!(l.take_pressure_stats().2, 2);
}
#[test]
fn only_current_media_progress_filters_a_delayed_receipt() {
    let mut link = Link::new(None, &[0; 32]);
    link.udp = true;
    link.burst = true;
    link.recovery = true;
    link.id = 12;
    let now = Instant::now();
    let original = link.pacer.hold;
    link.progress.record(10, 12, now);
    link.ack(3, now);
    assert_eq!(link.pacer.hold, original);
    assert_eq!(link.last_ack, 3);
    assert!(link.awaiting_ack.is_some());
    link.ack(4, now + Duration::from_millis(60));
    assert!(link.pacer.hold > now);
    // 确认丢失后仍需降低预算并暂停加速。
    link.loss_at(now + Duration::from_secs(1));
    assert!(link.budget < 75);
    assert!(link.pacer.hold >= now + Duration::from_secs(3));
}
#[test]
fn udp_after_a_receipt_stall_must_requalify_without_shortening_loss_backoff() {
    let mut link = Link::new(None, &[0; 32]);
    link.udp = true;
    link.burst = true;
    link.recovery = true;
    let t = Instant::now();
    let qualify = |link: &mut Link, at: Instant, n: usize| {
        for _ in 0..n {
            link.pacer
                .delivered
                .observe(at, Duration::from_millis(3), 48 * 1024);
        }
    };
    qualify(&mut link, t, 10);
    assert!(link.fast_recovery(t));
    link.pressure(t);
    assert!(!link.fast_recovery(t + Duration::from_millis(100)));
    let clear = t + Duration::from_millis(250);
    qualify(&mut link, clear, 7);
    assert!(!link.fast_recovery(clear));
    qualify(&mut link, clear, 1);
    assert!(link.fast_recovery(clear));
    link.pressure(clear);
    assert!(link.pacer.hold >= clear + Duration::from_secs(2));
    link.pressure(clear + Duration::from_millis(12));
    qualify(&mut link, clear, 20);
    assert!(!link.fast_recovery(clear + Duration::from_secs(1)));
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

#[cfg(test)]
fn native_acks(link: &mut Link, count: u32, delay_us: u64, full: bool) {
    let start = link.sample_start + Duration::from_micros(u64::from(link.sample_frames) * 16667);
    for i in 1..=count {
        let ack = start + Duration::from_micros(u64::from(i) * 16667);
        let now = ack - Duration::from_micros(delay_us);
        link.id += 1;
        let m = Meta {
            high_refresh: false,
            id: link.id,
            size: if full {
                usize::from(link.budget) * 1700
            } else {
                1024
            },
            w: 3840,
            h: 2160,
            key: false,
            hevc: false,
            rate: link.budget,
        };
        link.history.push_back((
            Frame {
                m,
                data: Vec::new(),
                arrived: now,
            },
            now,
            now,
            false,
        ));
        link.ack(link.id, ack);
        link.history.pop_front();
    }
}

#[test]
fn native_lan_step_requires_two_clean_windows_in_the_same_stream() {
    let mut l = Link::new(None, &[0; 32]);
    l.configure(NORMAL_MAX, true);
    l.prefer_stream(true, true);
    l.reset_sample(l.sample_start + Duration::from_secs(4));
    native_acks(&mut l, 48, 6000, true);
    assert_eq!(l.budget, NORMAL_MAX);
    assert!(l.previous_lan_sample);
    native_acks(&mut l, 1, 18000, true);
    native_acks(&mut l, 47, 6000, true);
    assert!(!l.previous_lan_sample);
    native_acks(&mut l, 48, 6000, true);
    assert_eq!(l.budget, NORMAL_MAX);
    assert!(l.previous_lan_sample);
    native_acks(&mut l, 48, 6000, true);
    assert_eq!(l.budget, CPU_LAN_STEP);
    l.prefer_stream(true, false);
    assert!(!l.previous_lan_sample);
    native_acks(&mut l, 576, 6000, true);
    assert_eq!(l.budget, NORMAL_MAX);
}

#[test]
fn native_4k_needs_actual_headroom_and_respects_fallbacks() {
    for (delay, full, expected) in [
        (1500, true, CPU_LAN_MAX),
        (6000, true, CPU_LAN_STEP),
        (7500, true, NORMAL_MAX),
        (100, false, 75),
    ] {
        let mut l = Link::new(None, &[0; 32]);
        l.configure(75, true);
        l.prefer_stream(true, true);
        native_acks(&mut l, 624, delay, full);
        assert_eq!(l.budget, expected);
        if expected == CPU_LAN_STEP {
            // One missed refresh is tolerated. The second in the same
            // sample drops the extra budget without waiting for a loss.
            native_acks(&mut l, 1, 18_000, true);
            native_acks(&mut l, 47, 6000, true);
            assert_eq!(l.budget, CPU_LAN_STEP);
            native_acks(&mut l, 2, 18_000, true);
            native_acks(&mut l, 46, 6000, true);
            assert_eq!(l.budget, NORMAL_MAX);
            native_acks(&mut l, 48, 6000, true);
            assert_eq!(l.budget, NORMAL_MAX);
            native_acks(&mut l, 384, 6000, true);
            assert_eq!(l.budget, CPU_LAN_STEP);
            l.udp = true;
            native_acks(&mut l, 96, 6000, true);
            assert_eq!(l.budget, NORMAL_MAX);
            l.udp = false;
            native_acks(&mut l, 384, 6000, true);
            assert_eq!(l.budget, CPU_LAN_STEP);
            l.loss_at(l.sample_start);
            assert!(l.budget <= NORMAL_MAX);
        } else if expected == CPU_LAN_MAX {
            native_acks(&mut l, 96, 14_000, true);
            assert_eq!(l.budget, NORMAL_MAX);
            native_acks(&mut l, 300, 1500, true);
            assert_eq!(l.budget, CPU_LAN_MAX);
            l.loss_at(l.sample_start);
            assert!(l.budget <= NORMAL_MAX);
            native_acks(&mut l, 300, 1500, true);
            assert_eq!(l.budget, CPU_LAN_MAX);
            l.prefer_stream(true, false);
            assert_eq!(l.budget, NORMAL_MAX);
        }
        l.manual(95);
        l.prefer_stream(true, true);
        native_acks(&mut l, 600, 1000, true);
        assert_eq!(l.budget, 95);
    }
}

#[test]
fn reliable_first_requires_sustained_pressure_and_respects_backoff() {
    let mut link = Link::new(None, &[0; 32]);
    link.prefer_stream(true, false);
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
    l.prefer_stream(true, false);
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
        link.prefer_stream(true, false);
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
