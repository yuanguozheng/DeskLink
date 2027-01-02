mod drag;
use desklink::drop_target;
mod helpers;
mod input;
mod stream;
use anyhow::{bail, ensure, Result};
use desklink::{video::Frame, wire::*};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    env,
    io::{self, Write},
    net::UdpSocket,
    os::fd::{AsRawFd, FromRawFd},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use stream::{target, Capture, Link};

static TERMINATING: AtomicBool = AtomicBool::new(false);
extern "C" fn terminate(_: libc::c_int) {
    TERMINATING.store(true, Ordering::Relaxed);
}
// systemd-run --pipe can keep both ends open after the SSH peer disappears.
// Never leave the session owner blocked in write(2) while a takeover waits.
struct SessionOutput {
    pipe: std::fs::File,
    failed: bool,
}

impl SessionOutput {
    fn open(pipe: std::fs::File) -> io::Result<Self> {
        let fd = pipe.as_raw_fd();
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(Self {
            pipe,
            failed: false,
        })
    }

    fn send(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut wait = libc::pollfd {
            fd: self.pipe.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        let mut blocked = None;
        loop {
            match self.pipe.write(data) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => return result,
            }
            if TERMINATING.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            if blocked.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(6) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "桌面输出阻塞超过 6 秒",
                ));
            }
            if unsafe { libc::poll(&mut wait, 1, 100) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

impl Write for SessionOutput {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // A partial wire frame cannot be followed by a new error frame.
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let result = self.send(data);
        self.failed = result.is_err();
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

enum Event {
    Control(Cmd),
    Input(Cmd, Instant),
    Ack(u32, Instant),
    Data(u8, Vec<u8>),
    Frame(u32, Frame),
    Failed(u32, String),
    End,
}
impl Event {
    fn blocks_input(&self) -> bool {
        !matches!(self, Event::Ack(..) | Event::Control(Cmd::Probe))
    }
}
fn rotate(ticket: &str, mode: &str, init: bool, high: bool) -> Result<()> {
    ensure!(
        matches!(mode, "keep" | "landscape" | "portrait"),
        "invalid orientation"
    );
    if !init && mode == "keep" {
        return Ok(());
    }
    ensure!(
        Command::new("./desklink-video-session")
            .env("DESKLINK_HIGH_REFRESH", if high { "1" } else { "0" })
            .args([if init { "init" } else { "rotate" }, ticket, mode])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status()?
            .success(),
        "屏幕方向切换失败"
    );
    Ok(())
}
fn active_high_refresh(modes: &str) -> bool {
    let mut active = modes.lines().filter_map(|line| {
        line.split_whitespace()
            .find(|token| token.contains('*'))?
            .split('*')
            .next()?
            .parse::<f64>()
            .ok()
    });
    active.next().is_some_and(|hz| hz >= 119.) && active.all(|hz| hz >= 119.)
}
fn high_refresh_available() -> bool {
    Command::new("xrandr")
        .arg("--current")
        .env("LC_ALL", "C")
        .output()
        .is_ok_and(|o| {
            o.status.success() && active_high_refresh(&String::from_utf8_lossy(&o.stdout))
        })
}
fn codec(s: String) -> String {
    match s.as_str() {
        "hevc" | "cpu" | "fast" => s,
        "va" if Path::new("use-vaapi").exists() => s,
        _ => "fast".into(),
    }
}
fn run(out: &Output, path: &Path, ticket: &str) -> Result<()> {
    let mut input = input::Input::open()?;
    let key = random()?;
    let file_key = random()?;
    let offers = drag::Offers::default();
    helpers::files(path, file_key, offers.clone())?;
    let sock = UdpSocket::bind("[::]:0")
        .or_else(|_| UdpSocket::bind("0.0.0.0:0"))
        .ok();
    if let Some(s) = &sock {
        s.set_nonblocking(true)?
    }
    let port = sock
        .as_ref()
        .and_then(|s| s.local_addr().ok())
        .map_or(0, |a| a.port());
    let mut link = Link::new(sock, &key);
    out.lock().unwrap().write_all(MAGIC)?;
    control(
        out,
        &Cmd::Hello {
            port,
            key,
            file_key,
            pixel_scroll: false,
            drop_target: true,
            refresh_switch: true,
        },
    )?;
    let (tx, rx) = mpsc::sync_channel(2);
    let sender = tx.clone();
    thread::spawn(move || {
        let mut r = std::io::stdin().lock();
        while let Ok((kind, b)) = read(&mut r) {
            let msg = match kind {
                CONTROL => match serde_json::from_slice(&b) {
                    Ok(Cmd::Ack(id)) => Event::Ack(id, Instant::now()),
                    Ok(c @ (Cmd::Key(..) | Cmd::Mouse(..) | Cmd::Release)) => {
                        Event::Input(c, Instant::now())
                    }
                    Ok(c) => Event::Control(c),
                    Err(_) => break,
                },
                CLIP | WRITE | PASTE => Event::Data(kind, b),
                _ => break,
            };
            if sender.send(msg).is_err() {
                return;
            }
        }
        let _ = sender.send(Event::End);
    });
    // A client can disappear between Hello and Start. Keep the same handshake
    // deadline but allow a confirmed takeover to interrupt that wait.
    let deadline = Instant::now() + Duration::from_secs(12);
    let start = loop {
        if TERMINATING.load(Ordering::Relaxed) {
            bail!("此会话已结束，桌面可能已被其他客户端接管");
        }
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(!left.is_zero(), "等待启动桌面超时");
        match rx.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(event) => break event,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(e) => return Err(e.into()),
        }
    };
    let Event::Control(Cmd::Start {
        mode,
        codec: name,
        limit,
        dynamic,
        mut scroll,
        bands,
        trace,
        burst,
        drag,
        local_cursor: _,
        upload_drop,
        high_refresh,
    }) = start
    else {
        bail!("no start")
    };
    offers.enabled.store(drag || upload_drop, Ordering::Release);
    if drag {
        let (output, held) = (out.clone(), input.left.clone());
        thread::spawn(move || {
            if let Err(e) = drag::watch(output, held, offers) {
                eprintln!("drag monitor stopped: {e}")
            }
        });
    }
    link.configure(limit, dynamic);
    link.trace = trace;
    link.burst = burst;
    let mut name = codec(name);
    let mut mode = mode;
    rotate(ticket, &mode, true, high_refresh)?;
    let mut speed_fallback = false;
    let mut requested_high = high_refresh;
    let mut eligible = requested_high && high_refresh_available();
    let mut high = eligible;
    let mut epoch = 1;
    let mut cap = Some(Capture::start(
        &name,
        link.budget,
        scroll,
        bands,
        high,
        epoch,
        tx.clone(),
    )?);
    let (mut audio, mut sync, mut holder) = (None, None, None);
    let mut last = Instant::now();
    let mut first = true;
    let mut previous = (String::new(), 0, false);
    // SSH stdout/stderr disappear on Finder launches. Keep only aggregate
    // video metrics, and never let a slow journal block the media loop.
    let journal = std::os::unix::net::UnixDatagram::unbound()
        .ok()
        .filter(|s| s.set_nonblocking(true).is_ok());
    let mut report = Instant::now();
    let (mut frames, mut bytes, mut keys, mut repairs, mut losses, mut changes) =
        (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut deferred = std::collections::VecDeque::with_capacity(4);
    let mut refresh = Instant::now() - Duration::from_secs(1);
    loop {
        if TERMINATING.load(Ordering::Relaxed) {
            input.handle(Cmd::Release);
            drop(cap.take());
            bail!("此会话已结束，桌面可能已被其他客户端接管");
        }
        if link.feedback_expired(Instant::now()) {
            // Clean EOF keeps the client's transport recovery path available.
            eprintln!("session_close reason=no_video_ack timeout_ms=8000");
            break;
        }
        let mut restart = false;
        let event = match deferred.pop_front() {
            Some(event) => Ok(event),
            None => rx.recv_timeout(Duration::from_millis(250)),
        };
        match event {
            Ok(Event::End | Event::Control(Cmd::Quit)) => break,
            Ok(Event::Input(c, at)) => input.dispatch(c, at, trace),
            Ok(Event::Ack(id, at)) => link.ack(id, at),
            Ok(Event::Control(c)) => match c {
                Cmd::Rotate(m) => {
                    input.handle(Cmd::Release);
                    drop(cap.take());
                    if let Err(e) = rotate(ticket, &m, false, requested_high) {
                        control(out, &Cmd::Status(e.to_string()))?
                    } else {
                        mode = m;
                    }
                    eligible = requested_high && high_refresh_available();
                    restart = true
                }
                Cmd::Codec(c) => {
                    speed_fallback = false;
                    name = codec(c);
                    restart = true
                }
                Cmd::HighRefresh(request) if request != requested_high => {
                    requested_high = request;
                    if mode != "keep" {
                        drop(cap.take());
                        rotate(ticket, &mode, false, request)?;
                        restart = true;
                    }
                    eligible = request && high_refresh_available();
                }
                Cmd::Rate(n) => link.manual(n),
                Cmd::Refresh if refresh.elapsed() > Duration::from_millis(180) => {
                    cap.as_mut().unwrap().command(1);
                    refresh = Instant::now()
                }
                Cmd::NoScroll => {
                    scroll = false;
                    cap.as_mut().unwrap().command(2)
                }
                Cmd::Missing(id, v) => {
                    repairs += 1;
                    link.repair(out, id, v)?
                }
                Cmd::Loss => {
                    losses += 1;
                    link.fallback();
                    cap.as_mut().unwrap().command(1)
                }
                Cmd::Probe => link.probe(),
                Cmd::Auto(v) => {
                    link.auto = v;
                    if !v {
                        link.probe_reset()
                    }
                }
                Cmd::Sync(v) => {
                    drop(sync.take());
                    if v {
                        sync = helpers::sync(out.clone()).ok();
                        if sync.is_none() {
                            control(out, &Cmd::Status("剪贴板服务不可用".into()))?
                        }
                    }
                }
                Cmd::Copy(v) => helpers::copy(out.clone(), v),
                Cmd::Audio(v) => {
                    drop(audio.take());
                    if v {
                        audio = helpers::audio(out.clone()).ok();
                        if audio.is_none() {
                            control(out, &Cmd::Status("音频服务不可用".into()))?
                        }
                    }
                }
                Cmd::Ping => control(out, &Cmd::Pong)?,
                _ => (),
            },
            Ok(Event::Data(k, b)) => {
                if let Err(e) = helpers::set_clip(&mut sync, &mut holder, k, &b) {
                    control(out, &Cmd::Status(format!("剪贴板: {e}")))?
                }
            }
            Ok(Event::Frame(e, f)) if epoch == e => {
                input.size = (f.m.w, f.m.h);
                frames += 1;
                bytes += f.m.size as u64;
                keys += u64::from(f.m.key);
                first = false;
                // ACKs and probe replies do not change input state. Preserve
                // ordering with all other commands, including paste and rotate.
                let mut barrier = deferred.iter().any(Event::blocks_input);
                link.send_frame(out, f, |until| {
                    while let Some(remaining) = until.checked_duration_since(Instant::now()) {
                        if barrier || deferred.len() >= 4 || TERMINATING.load(Ordering::Relaxed) {
                            thread::sleep(remaining);
                            break;
                        }
                        match rx.recv_timeout(remaining) {
                            Ok(Event::Input(c, at)) => input.dispatch(c, at, trace),
                            Ok(other) => {
                                barrier = other.blocks_input();
                                deferred.push_back(other);
                            }
                            Err(_) => break,
                        }
                    }
                })?;
                last = Instant::now();
                let state = (name.clone(), link.budget, link.udp);
                if state != previous {
                    if previous.1 != state.1 {
                        changes += 1;
                        cap.as_mut().unwrap().command(target(&name, link.budget))
                    }
                    control(out, &Cmd::Mode(name.clone(), link.budget, link.udp))?;
                    previous = state
                }
                let dt = report.elapsed().as_secs_f64();
                if dt >= 5. {
                    if let Some(s) = &journal {
                        let (peak_lag, peak_ms, cuts) = link.take_pressure_stats();
                        let msg = format!("<14>desklink-video: codec={name} high_refresh={high} size={}x{} udp={} budget={} changes={changes} fps={:.1} mbps={:.2} ack_ms={:.1} peak_ack_ms={peak_ms:.1} peak_lag={peak_lag} pressure_cuts={cuts} repair_frames={repairs} loss={losses} keys={keys}",input.size.0,input.size.1,link.udp,link.budget,frames as f64/dt,bytes as f64*8e-6/dt,link.ack_delay_ms());
                        let _ = s.send_to(msg.as_bytes(), "/dev/log");
                    }
                    // On 4K, prefer the lower-latency encoder if x265 cannot
                    // sustain the high-refresh timeline on a healthy link.
                    if high
                        && name == "hevc"
                        && input.size.0 as u64 * input.size.1 as u64 >= 3840 * 2160
                        && frames as f64 / dt < 110.
                        && losses == 0
                        && link.ack_delay_ms() < 15.
                    {
                        speed_fallback = true;
                        name = "fast".into();
                        restart = true;
                        eprintln!("capture_retry fps=120 codec=fast reason=throughput");
                    }
                    report = Instant::now();
                    (frames, bytes, keys, repairs, losses, changes) = (0, 0, 0, 0, 0, 0);
                }
            }
            Ok(Event::Failed(e, why)) if epoch == e => {
                if high {
                    eligible = false;
                    restart = true;
                    eprintln!("capture_retry fps=60 reason={why}");
                } else {
                    if name == "fast" {
                        bail!("采集器已退出 {why}")
                    }
                    name = "fast".into();
                    restart = true;
                    control(out, &Cmd::Status("采集异常，切换到 H.264".into()))?
                }
            }
            _ => (),
        }
        let next_high = eligible && link.refresh_allowed(Instant::now());
        if next_high != high {
            high = next_high;
            restart = true;
        }
        if restart {
            if !high && speed_fallback {
                speed_fallback = false;
                name = "hevc".into();
            }
            report = Instant::now();
            (frames, bytes, keys, repairs, losses, changes) = (0, 0, 0, 0, 0, 0);
            drop(cap.take());
            epoch += 1;
            cap = Some(Capture::start(
                &name,
                link.budget,
                scroll,
                bands,
                high,
                epoch,
                tx.clone(),
            )?);
            last = Instant::now();
            first = true
        }
        ensure!(
            last.elapsed() < Duration::from_secs(if first { 5 } else { 3 }),
            "采集超时"
        );
    }
    drop(audio);
    Ok(())
}
pub fn main() -> Result<()> {
    let a: Vec<_> = env::args().collect();
    if a.len() == 3 && a[1] == "files" {
        let t = &a[2];
        ensure!(
            t.len() == 13
                && t.starts_with("x870.")
                && t[5..].bytes().all(|b| b.is_ascii_hexdigit()),
            "bad ticket"
        );
        let base = std::path::PathBuf::from(&a[0]).parent().unwrap().to_owned();
        let dir = Command::new(base.join("desklink-video-session"))
            .args(["path", t, "0"])
            .stdin(Stdio::null())
            .output()?;
        ensure!(dir.status.success(), "session not available");
        let path = std::str::from_utf8(&dir.stdout)?.trim();
        return helpers::relay(Path::new(path));
    }
    ensure!(a.len() == 4, "需要通过 desklink-video-session 启动");
    // A takeover must release XTest input and reap the encoder before rotation recovery.
    unsafe {
        ensure!(
            libc::signal(libc::SIGTERM, terminate as *const () as libc::sighandler_t)
                != libc::SIG_ERR,
            "SIGTERM handler"
        );
    }
    let out = output(SessionOutput::open(unsafe {
        std::fs::File::from_raw_fd(1)
    })?);
    let result = run(&out, Path::new(&a[1]), &a[2]);
    if let Err(e) = &result {
        let _ = control(&out, &Cmd::Error(e.to_string()));
    }
    result
}

#[test]
fn input_barriers_preserve_control_order() {
    assert!(!Event::Ack(7, Instant::now()).blocks_input());
    assert!(!Event::Control(Cmd::Probe).blocks_input());
    for event in [
        Event::Data(PASTE, vec![1]),
        Event::Control(Cmd::Rotate("portrait".into())),
        Event::Control(Cmd::Quit),
        Event::End,
    ] {
        assert!(event.blocks_input());
    }
}

#[test]
fn refresh_only_uses_active_modes() {
    assert!(active_high_refresh("  2560x1440  144.00 119.88*+ 60.00"));
    assert!(!active_high_refresh("  3840x2160 120.00 60.00*+"));
    assert!(!active_high_refresh(
        "  3840x2160 120.00*\n  1920x1080 60.00*"
    ));
    assert!(!active_high_refresh(""));
}
