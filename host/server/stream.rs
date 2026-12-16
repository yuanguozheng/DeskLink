use crate::{helpers::Process, Event};
use anyhow::{ensure, Result};
use desklink::{video::*, wire::*};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{SocketAddr, UdpSocket},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub fn target(codec: &str, rate: u8) -> u8 {
    if codec == "hevc" {
        ((rate as u16 * 3 + 2) / 5) as u8
    } else {
        rate
    }
}
pub struct Capture {
    proc: Process,
    alive: Arc<AtomicBool>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed)
    }
}
impl Capture {
    pub fn start(
        codec: &str,
        rate: u8,
        scroll: bool,
        bands: bool,
        epoch: u32,
        tx: SyncSender<Event>,
    ) -> Result<Self> {
        let mut backend = codec;
        if codec == "hevc" {
            if std::path::Path::new("use-vulkan").exists() {
                backend = "vulkan"
            } else if std::path::Path::new("use-vaapi").exists() {
                backend = "hevc-vaapi"
            }
        }
        let mut grab = Command::new("./desklink-grab");
        // A killed SSH fixture or a server crash must not leave a detached X11 reader.
        use std::os::unix::process::CommandExt;
        let parent = std::process::id();
        unsafe {
            grab.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
        let mut proc = Process(
            grab.args([&target(codec, rate).to_string(), "60", backend])
                .env("OMP_WAIT_POLICY", "PASSIVE")
                .env("DESKLINK_BANDS", if scroll && bands { "1" } else { "0" })
                .env("DESKLINK_KEYFRAME_PIPE", "1")
                .env("DESKLINK_CAPTURE_CLOCK", "1")
                .env(
                    "DESKLINK_ROW_SHIFT",
                    if scroll && codec == "hevc" { "1" } else { "0" },
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let mut r = proc.0.stdout.take().unwrap();
        let alive = Arc::new(AtomicBool::new(true));
        let active = alive.clone();
        let hevc = codec == "hevc";
        thread::spawn(move || {
            let result = (|| -> Result<()> {
                while active.load(Ordering::Relaxed) {
                    let mut h = [0; 16];
                    r.read_exact(&mut h)?;
                    let size = be32(&h) as usize;
                    let (w, hgt) = (be32(&h[8..]), be32(&h[12..]));
                    ensure!(
                        (1..=MAX_FRAME).contains(&size)
                            && (1..=16384).contains(&w)
                            && (1..=16384).contains(&hgt),
                        "采集帧无效"
                    );
                    // Linux libstdc++ steady_clock and CLOCK_MONOTONIC share an epoch.
                    let arrived = if h[7] & 2 != 0 {
                        let mut stamp = [0; 8];
                        r.read_exact(&mut stamp)?;
                        let mut clock = libc::timespec {
                            tv_sec: 0,
                            tv_nsec: 0,
                        };
                        let now = Instant::now();
                        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut clock) } != 0 {
                            return Err(std::io::Error::last_os_error().into());
                        }
                        let us = clock.tv_sec as u64 * 1_000_000 + clock.tv_nsec as u64 / 1000;
                        let age = us.saturating_sub(u64::from_be_bytes(stamp));
                        now.checked_sub(Duration::from_micros(age)).unwrap_or(now)
                    } else {
                        Instant::now()
                    };
                    let mut data = vec![0; size];
                    r.read_exact(&mut data)?;
                    let m = Meta {
                        id: 0,
                        size,
                        w: w as u16,
                        h: hgt as u16,
                        key: h[7] & 1 != 0,
                        hevc,
                        rate,
                    };
                    if tx
                        .send(Event::Frame(epoch, Frame { m, data, arrived }))
                        .is_err()
                    {
                        return Ok(());
                    }
                }
                Ok(())
            })();
            if active.load(Ordering::Relaxed) {
                let _ = tx.send(Event::Failed(epoch, format!("{:?}", result.err())));
            }
        });
        Ok(Self { proc, alive })
    }
    pub fn command(&mut self, b: u8) {
        let _ = self.proc.0.stdin.as_mut().unwrap().write_all(&[b]);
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
    pub limit: u8,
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
    delay: f64,
    losses: u32,
    traffic: desklink::traffic::Traffic,
}
impl Link {
    pub fn new(s: Option<UdpSocket>, key: &[u8; 32]) -> Self {
        let now = Instant::now();
        Self {
            budget: 75,
            limit: 75,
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
            delay: 0.,
            losses: 0,
            traffic: desklink::traffic::Traffic::new("media_tx_mbps"),
        }
    }
    pub fn manual(&mut self, rate: u8) {
        self.pacer = Burst::new(Instant::now());
        self.limit = rate.clamp(8, 160);
        self.budget = self.limit;
        self.changed = Instant::now();
        self.good = self.changed;
    }
    pub fn loss(&mut self) {
        let t = Instant::now();
        self.good = t;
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
    pub fn ack(&mut self, id: u32, at: Instant) {
        if id <= self.last_ack || id > self.id {
            return;
        }
        self.last_ack = id;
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
            }
        }
        if self.good.elapsed() > Duration::from_secs(2)
            && self.changed.elapsed() > Duration::from_millis(600)
            && self.delay < 30.
        {
            self.backoff = 2;
            self.losses = 0;
            if self.budget < self.limit {
                self.budget = (self.budget + (self.budget / 8).max(2)).min(self.limit);
                self.changed = Instant::now()
            }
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
        self.history.push_back((f, now, Instant::now()));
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
