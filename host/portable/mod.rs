//! Runs in the logged-in user's interactive session. SSH launches only the
//! local relay so the capture process never lives in a Windows service session.
pub(crate) mod video;
#[cfg(any(native_amf, test))]
mod handoff;
#[cfg(native_amf)]
use handoff::{Policy, Target, Warmup};
#[cfg(any(native_amf, test))]
mod resize;
#[cfg(windows)]
mod windows_drag;
#[cfg(windows)]
use windows_drag as drops;
#[cfg(target_os = "macos")]
mod mac_drag;
#[cfg(target_os = "macos")]
use mac_drag as drops;
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod drops {
    use super::*;
    #[derive(Default)]
    pub struct Source;
    impl Source {
        pub fn press(&mut self, _: bool) {}
        pub fn poll(&mut self, _: [u16; 2]) -> Option<Vec<PathBuf>> {
            None
        }
    }
    pub fn destination(_: [u16; 2]) -> Result<PathBuf> {
        bail!("unsupported")
    }
}
#[cfg(target_os = "macos")]
use crate::mac::platform;
#[cfg(windows)]
use crate::windows::platform;
#[cfg(all(test, not(any(windows, target_os = "macos"))))]
mod platform {
    use super::*;
    pub fn init() -> Result<()> {
        Ok(())
    }
    pub fn size() -> (u16, u16) {
        (320, 180)
    }
    pub fn encoders(_: bool) -> Vec<&'static str> {
        vec!["libx264"]
    }
    pub fn key(_: u8, _: bool) {}
    pub fn mouse(_: u16, _: u16, _: u8, _: bool) {}
    pub fn clipboard() -> Option<String> {
        None
    }
    pub fn set_clip(_: &str) -> bool {
        false
    }
    pub fn choose() -> Option<PathBuf> {
        None
    }
    pub fn modifiers() -> u8 {
        37
    }
}

use crate::{files::*, link::Link, video::Frame, wire::*};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    path::PathBuf,
    sync::{
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

// The relay learns a random local credential from the SSH user's private
// profile. It never accepts a port, path or command from the remote caller.
pub(crate) fn user_endpoint() -> Result<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .context("user profile")?;
    let dir = PathBuf::from(home).join(".desklink");
    if !dir.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        #[cfg(windows)]
        fs::create_dir(&dir)?;
    }
    let md = dir.symlink_metadata()?;
    ensure!(md.is_dir(), "invalid state directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            md.mode() & 0o077 == 0 && md.uid() == unsafe { libc::geteuid() },
            "~/.desklink 权限应为 700"
        );
    }
    Ok(dir.join("desktop"))
}
fn local_auth(s: &mut TcpStream, key: &[u8; 32], role: Option<u8>) -> Result<u8> {
    use hmac::{Hmac, Mac};
    // Authenticate both sides before forwarding any SSH data. The two fresh
    // challenges and distinct labels bind the reply to this connection.
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(8)))?;
    let mut client = random::<32>()?;
    let mut server = random::<32>()?;
    let mut kind = [role.unwrap_or_default()];
    if role.is_some() {
        s.write_all(&client)?;
        s.write_all(&kind)?;
        s.read_exact(&mut server)?;
    } else {
        s.read_exact(&mut client)?;
        s.read_exact(&mut kind)?;
        s.write_all(&server)?;
    }
    let proof = |label: &[u8]| {
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(key).unwrap();
        mac.update(label);
        mac.update(&server);
        mac.update(&client);
        mac.update(&kind);
        mac
    };
    let (mine, peer) = if role.is_some() {
        (proof(b"bridge"), proof(b"desktop"))
    } else {
        (proof(b"desktop"), proof(b"bridge"))
    };
    s.write_all(&mine.finalize().into_bytes())?;
    let mut theirs = [0; 32];
    s.read_exact(&mut theirs)?;
    peer.verify_slice(&theirs)
        .map_err(|_| anyhow::anyhow!("local auth"))?;
    Ok(kind[0])
}
pub(crate) fn local_stream(files: bool) -> Result<TcpStream> {
    let path = user_endpoint()?;
    local_stream_at(path, files)
}
#[cfg(windows)]
fn tune_video_receiver(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{getsockopt, setsockopt, SOL_SOCKET, SO_RCVBUF};
    // One 240 Mbps picture can span many 64 KiB reads. On the Windows
    // loopback relay the default receive window periodically stalled the
    // tail of that picture for a full refresh, even with TCP_NODELAY.
    let socket = stream.as_raw_socket() as usize;
    let mut current = [0u8; 4];
    let mut len = 4;
    let target = 1024 * 1024i32;
    unsafe {
        if getsockopt(socket, SOL_SOCKET, SO_RCVBUF, current.as_mut_ptr(), &mut len) == 0
            && len == 4
            && i32::from_ne_bytes(current) < target
        {
            // Best effort. A restricted socket still carries normal video.
            let _ = setsockopt(socket, SOL_SOCKET, SO_RCVBUF, target.to_ne_bytes().as_ptr(), 4);
        }
    }
}
pub(crate) fn local_stream_at(path: PathBuf, files: bool) -> Result<TcpStream> {
    let mut file = fs::OpenOptions::new();
    file.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        file.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let f = file
        .open(path)
        .context("请在主机当前桌面启动 DeskLink Server")?;
    ensure!(f.metadata()?.is_file(), "invalid endpoint");
    let mut bytes = Vec::with_capacity(35);
    f.take(35).read_to_end(&mut bytes)?;
    ensure!(bytes.len() == 34, "invalid endpoint");
    let mut s = TcpStream::connect(("127.0.0.1", be16(&bytes)))?;
    local_auth(&mut s, bytes[2..].try_into()?, Some(u8::from(files)))?;
    #[cfg(windows)]
    if !files {
        tune_video_receiver(&s);
    }
    s.set_read_timeout(None)?;
    s.set_nodelay(true)?;
    Ok(s)
}
pub fn bridge(files: bool) -> Result<()> {
    let mut s = local_stream(files)?;
    let mut wr = s.try_clone()?;
    thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut wr);
        let _ = wr.shutdown(Shutdown::Write);
    });
    let mut out = std::io::stdout().lock();
    let mut buf = vec![0; 65536];
    loop {
        let n = s.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        out.write_all(&buf[..n])?;
        out.flush()?;
    }
}
struct Owner {
    id: String,
    file_key: [u8; 32],
    offers: crate::offers::Offers,
    stop: std::sync::atomic::AtomicBool,
}
type Slot = Arc<Mutex<Option<Arc<Owner>>>>;

pub fn serve(port: u16) -> Result<()> {
    platform::init()?;
    #[cfg(target_os = "macos")]
    return platform::with_display_events(move || serve_ready(port));
    #[cfg(not(target_os = "macos"))]
    serve_ready(port)
}

fn serve_ready(port: u16) -> Result<()> {
    ensure!(
        video::ffmpeg()
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .status()
            .context("需要 FFmpeg，请检查 PATH 或 DESKLINK_FFMPEG")?
            .success(),
        "FFmpeg 不可用"
    );
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let key = random::<32>()?;
    #[cfg(windows)]
    let managed = crate::service::is_worker();
    #[cfg(not(windows))]
    let managed = false;
    #[cfg(windows)]
    let path = if managed {
        crate::service::worker_relay()?
    } else {
        user_endpoint()?
    };
    #[cfg(not(windows))]
    let path = user_endpoint()?;
    if !managed && path.exists() {
        let old = fs::read(&path)?;
        if old.len() == 34 && TcpStream::connect(("127.0.0.1", be16(&old))).is_ok() {
            bail!("已有本地主机进程，先关闭旧进程再启动")
        }
    }
    let tmp = path.with_extension(format!("{:016x}", u64::from_be_bytes(random()?)));
    let mut opt = fs::OpenOptions::new();
    opt.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600);
    }
    opt.open(&tmp)?
        .write_all(&[&listener.local_addr()?.port().to_be_bytes()[..], &key].concat())?;
    fs::rename(tmp, path)?;
    // 回环中继同时供兼容模式使用，对外监听只接受已加密的 DeskLink 协议。
    if !managed {
        thread::spawn(move || {
            if let Err(e) = crate::direct::serve(port) {
                eprintln!("DeskLink: {e}");
                std::process::exit(1);
            }
        });
    }
    let slot: Slot = Default::default();
    for socket in listener.incoming() {
        let mut s = socket?;
        let sessions = slot.clone();
        match local_auth(&mut s, &key, None) {
            Ok(0) => {
                thread::spawn(move || {
                    if let Err(e) = claim(&mut s, &sessions) {
                        eprintln!("桌面会话结束 {e}");
                    }
                    let _ = s.shutdown(Shutdown::Both);
                });
            }
            Ok(1) if !secure_console() => {
                thread::spawn(move || {
                    let _ = files(s, &sessions);
                });
            }
            _ => (),
        }
    }
    Ok(())
}
fn files(s: TcpStream, slot: &Slot) -> Result<()> {
    files_at(s, slot, drops::destination)
}
fn files_at(
    mut s: TcpStream,
    slot: &Slot,
    resolve: impl FnOnce([u16; 2]) -> Result<PathBuf>,
) -> Result<()> {
    let owner = slot.lock().unwrap().clone().context("no desktop")?;
    let mut key = [0; 32];
    s.read_exact(&mut key)?;
    ensure!(key == owner.file_key, "invalid session");
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    let mut request = [0; 5];
    s.read_exact(&mut request)?;
    let mut check = |_: usize, _: usize, _: u64, _: u64| {
        ensure!(
            !owner.stop.load(std::sync::atomic::Ordering::Acquire),
            "session closed"
        );
        Ok(())
    };
    check(0, 0, 0, 0)?;
    match request[0] {
        1 => {
            receive_files(&mut s, &downloads()?, &mut check)?;
            s.write_all(b"OK")?;
        }
        2 => {
            if let Some(p) = platform::choose() {
                send_files(&mut s, &[p], be32(&request[1..]).min(2500), &mut check)?;
            } else {
                s.write_all(&[0, 0])?
            }
        }
        3 if owner
            .offers
            .enabled
            .load(std::sync::atomic::Ordering::Acquire) =>
        {
            let mut bytes = [0; 10];
            s.read_exact(&mut bytes)?;
            let p = owner.offers.take(
                u64::from_be_bytes(bytes[..8].try_into()?),
                be16(&bytes[8..]) as usize,
            )?;
            send_files(&mut s, &[p], be32(&request[1..]).min(2500), &mut check)?;
        }
        4 if owner
            .offers
            .enabled
            .load(std::sync::atomic::Ordering::Acquire) =>
        {
            let mut xy = [0; 4];
            s.read_exact(&mut xy)?;
            let point = [be16(&xy[..2]), be16(&xy[2..])];
            let (dir, code) = match resolve(point) {
                Ok(dir) => (dir, 3),
                Err(_) => (downloads()?, 0),
            };
            receive_files(&mut s, &dir, &mut check)?;
            s.write_all(&[b'O', b'K', code])?;
        }
        _ => bail!("bad file action"),
    }
    Ok(())
}
fn claim(s: &mut TcpStream, slot: &Slot) -> Result<()> {
    use std::sync::atomic::Ordering;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    let out = output(s.try_clone()?);
    let old = slot.lock().unwrap().clone();
    if let Some(owner) = old {
        out.lock().unwrap().write_all(MAGIC)?;
        control(&out, &Cmd::Busy("其他桌面客户端".into(), owner.id.clone()))?;
        let expected = format!("REPLACE {}\n", owner.id);
        let mut b = vec![0; expected.len()];
        s.read_exact(&mut b)?;
        ensure!(b == expected.as_bytes(), "未确认接管");
        owner.stop.store(true, Ordering::Release);
        for _ in 0..100 {
            if slot.lock().unwrap().is_none() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    let owner = Arc::new(Owner {
        id: format!("{:032x}", u128::from_be_bytes(random()?)),
        file_key: random()?,
        offers: Default::default(),
        stop: false.into(),
    });
    {
        let mut g = slot.lock().unwrap();
        if g.is_some() {
            drop(g);
            out.lock().unwrap().write_all(MAGIC)?;
            return control(&out, &Cmd::Error("当前连接已变化，请重试".into()));
        }
        *g = Some(owner.clone());
    }
    eprintln!("DeskLink · 远程连接开始");
    let result = desktop(s, &out, &owner);
    owner.stop.store(true, Ordering::Release);
    *slot.lock().unwrap() = None;
    if let Err(e) = &result {
        let _ = control(&out, &Cmd::Error(e.to_string()));
    }
    eprintln!("DeskLink · 远程连接结束");
    result
}
#[derive(Default)]
struct Input {
    held: std::collections::BTreeSet<u8>,
    buttons: [bool; 4],
    last: (u16, u16),
}
impl Input {
    // 按钮状态、Finder 拖动信息和线程本地的 Quartz 标志
    // 始终由同一会话线程管理，UDP 分批发送期间也如此。
    fn dispatch(
        &mut self,
        cmd: &Cmd,
        source: &mut Option<drops::Source>,
        offered: &mut bool,
        #[cfg(native_amf)] resize: &mut Option<resize::Resize>,
    ) -> bool {
        match *cmd {
            Cmd::Key(k, b) => self.key(k, b),
            #[cfg(target_os = "macos")]
            Cmd::Scroll(x, y, dx, dy) => {
                self.last = (x, y);
                platform::scroll(x, y, dx, dy)
            }
            Cmd::Mouse(x, y, k, b) if k <= 7 => {
                if (1..=3).contains(&k) {
                    self.buttons[k as usize] = b;
                }
                if k == 1 {
                    *offered = false;
                    if let Some(d) = source.as_mut() {
                        d.press(b);
                    }
                }
                #[cfg(native_amf)]
                if k == 0 && self.buttons[1] && resize.as_mut().is_some_and(|drag| drag.hold(x, y))
                {
                    return true;
                }
                self.last = (x, y);
                platform::mouse(x, y, k, b)
            }
            Cmd::Release => {
                #[cfg(native_amf)]
                if let Some(drag) = resize.as_mut() {
                    drag.reset();
                }
                if let Some(d) = source.as_mut() {
                    d.press(false);
                }
                *self = Input::default();
            }
            _ => return false,
        }
        true
    }
    fn key(&mut self, k: u8, down: bool) {
        if down {
            self.held.insert(k);
        } else {
            self.held.remove(&k);
        }
        platform::key(k, down)
    }
    fn shortcut(&mut self, k: u8) {
        let m = platform::modifiers();
        self.key(m, true);
        self.key(k, true);
        self.key(k, false);
        self.key(m, false)
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        for &k in &self.held {
            platform::key(k, false)
        }
        for k in 1..4 {
            if self.buttons[k] {
                platform::mouse(self.last.0, self.last.1, k as u8, false)
            }
        }
        #[cfg(target_os = "macos")]
        platform::clear_clicks();
    }
}
// Read-side timestamps exclude time the session loop spends flushing video,
// restarting FFmpeg, processing clipboard events or waiting for the encoder.
enum Event {
    Ack(u32, Instant),
    Command(Cmd),
    Clip(u8, Vec<u8>),
    Frame(u64, Frame),
    #[cfg(any(native_amf, test))]
    Hint(u64, handoff::Hint),
    End(u64),
    Closed,
}

#[cfg(any(target_os = "macos", test))]
mod interactive;
#[cfg(any(target_os = "macos", test))]
mod cursor;

#[cfg(native_amf)]
fn retire_encoder(process: video::Process) {
    // Waiting for AMF/D3D teardown on the session loop can stall several
    // frames. Process::drop still kills and reaps the child on spawn failure.
    let _ = thread::Builder::new()
        .name("retire-encoder".into())
        .spawn(move || drop(process));
}

fn capture(
    #[cfg(target_os = "macos")] local_cursor: bool,
    tx: &SyncSender<Event>,
    size: (u16, u16),
    name: &str,
    rate: u8,
    id: u64,
    high: bool,
) -> Result<video::Process> {
    let hevc = name.starts_with("hevc");
    let native = name.ends_with("_sck") || name.ends_with("_native_dxgi");
    #[cfg(native_amf)]
    let mut clock = video::PipeClock::new(name, size);
    #[cfg(native_amf)]
    let reader_paces = clock.is_some();
    #[cfg(not(native_amf))]
    let reader_paces = false;
    let mut p = video::start(
        #[cfg(target_os = "macos")]
        local_cursor,
        size,
        name,
        rate,
        high,
        reader_paces,
    )?;
    let r = p.0.stdout.take().unwrap();
    #[cfg(windows)]
    if native {
        if let Some(stderr) = p.0.stderr.take() {
            use std::io::{BufRead, BufReader};
            #[cfg(native_amf)]
            let feedback = tx.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    #[cfg(native_amf)]
                    if let Some(hint) = handoff::Hint::parse(&line) {
                        let _ = feedback.send(Event::Hint(id, hint));
                        continue;
                    }
                    if line.starts_with("amf ") {
                        video_log(format!("gen={id} {line}"));
                    }
                }
            });
        }
    } else if let Some(lengths) = p.0.stderr.take() {
        // Drain both FFmpeg pipes independently of socket and scheduling
        // delays. A short bounded queue preserves the HEVC reference chain.
        let (enqueue, packets) = mpsc::sync_channel(3);
        thread::spawn(move || {
            if let Err(err) = video::sized_hevc(lengths, r, size, |f| enqueue.send(f).is_ok()) {
                video_log(format!("packet_error gen={id} {err}"));
            }
        });
        let t = tx.clone();
        thread::spawn(move || {
            let mut clock = video::SendClock::default();
            for frame in packets {
                let due = clock.deadline(frame.arrived);
                let delay = due.saturating_duration_since(Instant::now());
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
                if t.send(Event::Frame(id, frame)).is_err() {
                    return;
                }
            }
            let _ = t.send(Event::End(id));
        });
        return Ok(p);
    }
    let t = tx.clone();
    thread::spawn(move || {
        if let Err(e) = video::receive(r, hevc, size, native, |mut f| {
            f.m.high_refresh = high;
            #[cfg(native_amf)]
            if let Some(clock) = clock.as_mut() {
                clock.wait();
            }
            t.send(Event::Frame(id, f)).is_ok()
        }) {
            eprintln!("encoder {e}");
        }
        let _ = t.send(Event::End(id));
    });
    Ok(p)
}
#[cfg(windows)]
fn video_log(message: String) {
    if cfg!(test) {
        return;
    }
    // Bounded, best-effort logging outside the capture and input threads.
    static TX: std::sync::OnceLock<SyncSender<String>> = std::sync::OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(32);
        thread::spawn(move || {
            #[cfg(windows)]
            let endpoint=if secure_console(){crate::service::worker_relay()}else{user_endpoint()};
            #[cfg(not(windows))]
            let endpoint=user_endpoint();
            let Ok(endpoint)=endpoint else{return};
            let path = endpoint.with_file_name("video.log");
            for line in rx {
                if fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file()) {
                    continue;
                }
                if fs::metadata(&path).is_ok_and(|m| m.len() >= 512 * 1024)
                    && fs::rename(&path, path.with_extension("old")).is_err()
                {
                    continue;
                }
                if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
                    let _ = writeln!(f, "{line}");
                }
            }
        });
        tx
    });
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let _ = tx.try_send(format!("{ms} pid={} {message}", std::process::id()));
}

// CLI encoders have no live IDR/rate control pipe. Restarting on each
// refresh interrupts capture and can cause a new burst of recovery requests.
struct EncoderWindow {
    pending: Option<Instant>,
    start: Instant,
    bytes: u64,
    busy: u8,
}
impl EncoderWindow {
    fn new(now: Instant) -> Self {
        Self {
            pending: None,
            start: now,
            bytes: 0,
            busy: 0,
        }
    }
    fn request(&mut self, now: Instant) {
        self.pending.get_or_insert(now);
    }
    fn expired(&self, now: Instant) -> bool {
        self.pending
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(850))
    }
    fn sample(&mut self, now: Instant, bytes: usize, encoded: u8, budget: u8) -> bool {
        self.bytes += bytes as u64;
        let us = now.saturating_duration_since(self.start).as_micros() as u64;
        if us < 1_000_000 {
            return false;
        }
        // A lower ceiling already met by actual VBR output needs no restart.
        let load = self.bytes * 8;
        let busy = if budget < encoded {
            load > us * u64::from(budget)
        } else {
            load * 10 >= us * u64::from(encoded) * 7
        };
        self.busy = if busy && budget.abs_diff(encoded) >= encoded / 3 {
            self.busy.saturating_add(1)
        } else {
            0
        };
        self.bytes = 0;
        self.start = now;
        self.busy >= 2
    }
}
fn secure_console()->bool{
    #[cfg(windows)] {crate::service::secure()}
    #[cfg(not(windows))] {false}
}
fn desktop(s: &mut TcpStream, out: &Output, owner: &Owner) -> Result<()> {
    #[cfg(windows)]
    let _dpi = platform::CaptureDpi::enter();
    #[cfg(windows)]
    let _desktop=crate::service::attach_input()?;
    let secure=secure_console();
    let key = random()?;
    let (mut link, port) = Link::bind_media(&key);
    out.lock().unwrap().write_all(MAGIC)?;
    control(
        out,
        &Cmd::Hello {
            key,
            file_key: owner.file_key,
            pixel_scroll: cfg!(target_os = "macos"),
            drop_target: !secure,
            refresh_switch: cfg!(target_os = "macos"),
            port,
        },
    )?;
    s.set_read_timeout(Some(Duration::from_secs(12)))?;
    let (k, b) = read(s)?;
    ensure!(k == CONTROL, "start");
    let Cmd::Start {
        codec,
        limit,
        dynamic,
        burst,
        trace,
        drag,
        #[cfg(target_os = "macos")]
        local_cursor,
        upload_drop,
        high_refresh,
        ..
    } = serde_json::from_slice(&b)?
    else {
        bail!("start")
    };
    owner
        .offers
        .enabled
        .store(!secure && (drag || upload_drop), std::sync::atomic::Ordering::Release);
    let mut source = (drag && !secure).then(drops::Source::default);
    let mut offered = false;
    link.configure(limit, dynamic);
    link.burst = burst;
    link.trace = trace;
    #[cfg(target_os = "macos")]
    if burst {
        // 这里只设置负责分批发送和处理输入的会话线程，
        // 不改变监听、文件传输和剪贴板线程的调度。
        unsafe {
            libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0);
        }
    }
    let (tx, rx) = mpsc::sync_channel(6);
    #[cfg(target_os = "macos")]
    let mut timed = interactive::DuringSend::default();
    let mut r = s.try_clone()?;
    let input_tx = tx.clone();
    thread::spawn(move || {
        while let Ok((k, b)) = read(&mut r) {
            let ev = match k {
                CONTROL => {
                    if let Ok(c) = serde_json::from_slice(&b) {
                        match c {
                            Cmd::Ack(id) => Event::Ack(id, Instant::now()),
                            other => Event::Command(other),
                        }
                    } else {
                        break;
                    }
                }
                CLIP | WRITE | PASTE => Event::Clip(k, b),
                _ => break,
            };
            if input_tx.send(ev).is_err() {
                return;
            }
        }
        let _ = input_tx.send(Event::Closed);
    });
    let mut input = Input::default();
    #[cfg(native_amf)]
    let mut resize = (!secure && platform::fast_desktop()).then(resize::Resize::default);
    let mut sync = false;
    let mut last_text = None;
    let mut seq = [0u8; 4];
    let mut check = Instant::now();
    #[cfg(target_os = "macos")]
    let mut clip_revision = None;
    let clip_interval = Duration::from_millis(if cfg!(target_os = "macos") { 40 } else { 350 });
    let size = platform::size();
    ensure!(size.0 >= 2 && size.1 >= 2, "无法获取主显示器尺寸");
    let mut choices = platform::encoders(codec == "hevc");
    #[cfg(target_os = "macos")]
    let capable = platform::supports_high_refresh();
    #[cfg(not(target_os = "macos"))]
    let capable = false;
    let mut requested_high = capable && high_refresh;
    let mut high = requested_high;
    let mut generation = 0;
    let mut issued = 0;
    let mut prev = None;
    let mut last_restart = Instant::now();
    let mut encoder = None;
    #[cfg(target_os = "macos")]
    let mut shapes = cursor::Shapes::default();
    let mut encoded_rate = link.budget;
    let mut last_frame = Instant::now();
    let mut last_key_request = None::<Instant>;
    #[cfg(target_os = "macos")]
    let mut long_gop = false;
    let mut recovery = EncoderWindow::new(Instant::now());
    let mut last_adjust = Instant::now();
    #[cfg(native_amf)]
    let automatic_handoff = std::env::var_os("DESKLINK_ENCODER").is_none();
    #[cfg(native_amf)]
    let mut handoff = Policy::default();
    #[cfg(native_amf)]
    let mut warming: Option<Warmup<video::Process>> = None;
    let mut want_hevc = codec == "hevc";
    let mut telemetry = Instant::now();
    #[cfg(windows)]
    let mut timings = Vec::<(u64, u64, u64)>::with_capacity(360);
    #[cfg(windows)]
    let mut peak_bytes = 0;
    #[cfg(windows)]
    let mut last_packet = None::<Instant>;
    let (mut frames, mut keys, mut refreshes, mut losses, mut adjustments) = (0u64, 0, 0, 0, 0);
    loop {
        ensure!(
            !owner.stop.load(std::sync::atomic::Ordering::Acquire),
            "此会话已结束，桌面已被接管"
        );
        if link.feedback_expired(Instant::now()) {
            // Clean EOF keeps the client's transport recovery path available.
            eprintln!("session_close reason=no_video_ack timeout_ms=8000");
            break;
        }
        #[cfg(target_os = "macos")]
        shapes.poll(out)?;
        if input.buttons[1] && !offered {
            if let Some(paths) = source.as_mut().and_then(|d| d.poll(input.last.into())) {
                offered = true;
                match owner.offers.offer(paths) {
                    Ok(msg) => control(out, &msg)?,
                    Err(e) => control(out, &Cmd::Status(e.to_string()))?,
                }
            }
        }
        let target_high = requested_high
            && choices.first().is_some_and(|s| s.ends_with("_sck"))
            && link.refresh_allowed(Instant::now());
        if target_high != high {
            high = target_high;
            encoder = None;
        }
        if encoder.is_none() {
            #[cfg(native_amf)]
            if let Some(pending) = warming.take() {
                retire_encoder(pending.encoder);
            }
            let name = *choices
                .first()
                .context("采集失败，请检查录屏授权、FFmpeg 和编码器")?;
            #[cfg(windows)]
            link.prefer_stream(
                matches!(
                    name,
                    "hevc_amf_dxgi"
                        | "hevc_amf_sized_dxgi"
                        | "hevc_amf_native_dxgi"
                        | "h264_x264_native_dxgi"
                ),
                name == "h264_x264_native_dxgi" && u32::from(size.0) * u32::from(size.1) >= 3840 * 2160,
            );
            issued += 1;
            generation = issued;
            #[cfg(windows)]
            {
                last_packet = None;
                video_log(format!(
                    "start gen={generation} size={}x{} capture={} encoder={name} rate={}",
                    size.0,
                    size.1,
                    if matches!(name, "hevc_amf_native_dxgi" | "h264_x264_native_dxgi") {
                        // The capture thread reports the actual WGC/DXGI source after opening it.
                        "native"
                    } else if name.ends_with("_dxgi") {
                        "dxgi"
                    } else {
                        "gdi"
                    },
                    link.budget
                ));
            }
            encoded_rate = link.budget;
            eprintln!(
                "capture {}x{} {name} {encoded_rate}M generation={generation} high_refresh={high}",
                size.0, size.1
            );
            recovery = EncoderWindow::new(Instant::now());
            last_key_request = None;
            #[cfg(target_os = "macos")]
            {
                long_gop = false;
            }
            encoder = Some(capture(
                #[cfg(target_os = "macos")]
                shapes.configure(out, local_cursor && name.ends_with("_sck"))?,
                &tx,
                size,
                name,
                encoded_rate,
                generation,
                high,
            )?);
            last_restart = Instant::now();
            last_frame = last_restart;
        }
        let timeout = Duration::from_millis(100);
        #[cfg(target_os = "macos")]
        let timeout = link.poll_idle_path(timeout);
        #[cfg(native_amf)]
        let timeout = resize.as_ref().map_or(timeout, |r| r.timeout(Instant::now()));
        #[cfg(target_os = "macos")]
        let incoming = timed.next(
            &rx,
            if sync {
                timeout.min(clip_interval.saturating_sub(check.elapsed()))
            } else {
                timeout
            },
        );
        #[cfg(not(target_os = "macos"))]
        let incoming = rx.recv_timeout(timeout);
        #[cfg(native_amf)]
        if let Some(drag) = resize.as_mut() {
            // Button and wheel packets already carry the final coordinates.
            // Keep keys and release ordered relative to deferred mouse moves.
            match &incoming {
                Ok(Event::Command(Cmd::Mouse(_, _, 1..=7, _))) => drag.reset(),
                _ => {
                    let flush = matches!(&incoming, Ok(Event::Command(Cmd::Key(..) | Cmd::Release)));
                    if let Some((x, y)) = drag.take(Instant::now(), flush) {
                        input.last = (x, y);
                        platform::mouse(x, y, 0, false);
                    }
                }
            }
        }
        #[cfg(native_amf)]
        if let Some(pending) = warming.as_ref() {
            match pending.ready(Instant::now(), generation, incoming.as_ref().ok()) {
                Ok(false) => {}
                Err(reason) => {
                    video_log(format!("handoff gen={generation} cancelled={reason}"));
                    retire_encoder(warming.take().unwrap().encoder);
                }
                Ok(true) => {
                    let next = warming.take().unwrap();
                    let gap = last_frame.elapsed().as_micros();
                    if let Some(old) = encoder.replace(next.encoder) {
                        retire_encoder(old);
                    }
                    generation = next.id;
                    last_restart = next.started;
                    encoded_rate = next.rate;
                    let name = next.target.name();
                    handoff.committed(generation, next.target);
                    choices.retain(|&encoder| encoder != name);
                    choices.insert(0, name);
                    link.prefer_stream(
                        true,
                        next.target == Target::Cpu && u32::from(size.0) * u32::from(size.1) >= 3840 * 2160,
                    );
                    recovery = EncoderWindow::new(Instant::now());
                    last_key_request = None;
                    video_log(format!(
                        "handoff gen={generation} encoder={name} startup_ms={} gap_us={gap}",
                        last_restart.elapsed().as_millis()
                    ));
                    // 继续在原连接发送这一帧。旧编码器的迟到消息由代号过滤。
                }
            }
        }
        #[cfg(native_amf)]
        if automatic_handoff && want_hevc && warming.is_none() {
            let target = incoming.as_ref().ok().and_then(|event| {
                handoff.observe(generation, choices[0], event, Instant::now())
            });
            if let Some(target) = target {
                // 失败的子进程也要占用独立代号，防止它的迟到 EOF 取消下一次预热。
                issued += 1;
                let started = Instant::now();
                let rate = match target {
                    Target::Cpu => link.budget,
                    Target::Amf => link.budget.min(crate::link::NORMAL_MAX),
                };
                let name = target.name();
                video_log(format!("handoff gen={generation} next={issued} reason={}", target.reason()));
                match capture(&tx, size, name, rate, issued, high) {
                    Ok(process) => {
                        warming = Some(Warmup {
                            id: issued,
                            started,
                            rate,
                            target,
                            encoder: process,
                        });
                    }
                    Err(e) => video_log(format!("handoff gen={generation} cancelled=spawn error={e}")),
                }
            }
        }
        match incoming {
            Ok(Event::Closed | Event::Command(Cmd::Quit)) => break,
            Ok(Event::Ack(id, at)) => link.ack(id, at),
            Ok(Event::Command(ref c))
                if input.dispatch(
                    c,
                    &mut source,
                    &mut offered,
                    #[cfg(native_amf)]
                    &mut resize,
                ) => {}
            Ok(Event::Command(c)) => match c {
                Cmd::HighRefresh(request) => {
                    requested_high = capable && request;
                }
                Cmd::Rate(n) => {
                    link.manual(n);
                    if !cfg!(target_os = "macos")
                        && link.budget != encoded_rate
                        && encoder.as_ref().is_some_and(|p| p.0.stdin.is_none())
                    {
                        encoder = None;
                    }
                }
                Cmd::Codec(c) => {
                    let next = c == "hevc";
                    if next != want_hevc {
                        want_hevc = next;
                        choices = platform::encoders(next);
                        encoder = None;
                    }
                }
                Cmd::Auto(v) => {
                    link.auto = v;
                    if !v {
                        link.probe_reset();
                    }
                }

                Cmd::Probe => link.probe(),
                Cmd::Missing(i, v) => link.repair(out, i, v)?,
                Cmd::Loss => {
                    link.fallback();
                    losses += 1;
                    recovery.request(Instant::now());
                }
                Cmd::Refresh => {
                    refreshes += 1;
                    recovery.request(Instant::now());
                }
                Cmd::Sync(v) if !secure => {
                    sync = v;
                    #[cfg(target_os = "macos")]
                    {
                        clip_revision = v.then(platform::clip_revision);
                    }
                    last_text = if v { platform::clipboard() } else { None };
                    seq = [0; 4];
                }
                Cmd::Copy(select) if !secure => {
                    if select {
                        input.shortcut(54);
                        thread::sleep(Duration::from_millis(80));
                    }
                    if let Some(text) = platform::clipboard() {
                        send(out, MANUAL, b"T", text.as_bytes())?
                    }
                }
                Cmd::Audio(true) => control(out, &Cmd::Status("此主机尚未支持声音".into()))?,
                Cmd::Rotate(_) => control(out, &Cmd::Status("此主机保持主屏方向".into()))?,
                Cmd::Ping => control(out, &Cmd::Pong)?,
                _ => (),
            },
            Ok(Event::Clip(k, b)) if !secure => {
                let data = if k == CLIP {
                    if !sync || b.len() < 5 {
                        continue;
                    }
                    seq.copy_from_slice(&b[..4]);
                    &b[4..]
                } else {
                    &b[..]
                };
                if valid_clip(data) && data[0] == b'T' {
                    let text = std::str::from_utf8(&data[1..])?;
                    if platform::set_clip(text) {
                        last_text = Some(text.to_owned());
                        if k == PASTE {
                            input.shortcut(55);
                        }
                    }
                } else {
                    control(out, &Cmd::Status("此主机仅支持文本剪贴板".into()))?;
                }
            }
            Ok(Event::End(id)) if id == generation => {
                eprintln!("capture_end generation={id} reason=eof");
                if high {
                    requested_high = false;
                } else {
                    choices.remove(0);
                }
                encoder = None;
            }
            Ok(Event::Frame(id, f)) if id == generation => {
                last_frame = Instant::now();
                frames += 1;
                if f.m.key {
                    keys += 1;
                    recovery.pending = None;
                }
                let frame_bytes = f.m.size;
                #[cfg(windows)]
                {
                    peak_bytes = peak_bytes.max(frame_bytes);
                }
                let codec = if f.m.hevc { "hevc" } else { "fast" };
                #[cfg(windows)]
                let arrived = f.arrived;
                #[cfg(windows)]
                let before_send = Instant::now();
                link.send_frame(out, f, |due| {
                    #[cfg(target_os = "macos")]
                    timed.poll(&rx, |cmd| {
                        if owner.stop.load(std::sync::atomic::Ordering::Acquire) {
                            return false;
                        }
                        // 松开鼠标前，先让 Finder 判断是否拖到了边缘。
                        if source.is_some()
                            && input.buttons[1]
                            && !offered
                            && [input.last.0, input.last.1]
                                .iter()
                                .any(|v| !(1024..=64511).contains(v))
                        {
                            return false;
                        }
                        input.dispatch(cmd, &mut source, &mut offered)
                    });
                    if let Some(left) = due.checked_duration_since(Instant::now()) {
                        thread::sleep(left);
                    }
                })?;
                #[cfg(windows)]
                if let Some(previous) = last_packet.replace(arrived) {
                    timings.push((
                        arrived.saturating_duration_since(previous).as_micros() as u64,
                        before_send.saturating_duration_since(arrived).as_micros() as u64,
                        before_send.elapsed().as_micros() as u64,
                    ));
                } else {
                    video_log(format!(
                        "first gen={generation} startup_ms={}",
                        last_restart.elapsed().as_millis()
                    ));
                }
                let mode = (codec, link.budget, link.udp);
                if prev != Some(mode) {
                    control(out, &Cmd::Mode(codec.into(), link.budget, link.udp))?;
                    prev = Some(mode);
                }
                if !cfg!(target_os = "macos")
                    && encoder.as_ref().is_some_and(|p| p.0.stdin.is_none())
                    && recovery.sample(Instant::now(), frame_bytes, encoded_rate, link.budget)
                    && link.rate_settled(encoded_rate, Instant::now())
                    && last_restart.elapsed() > Duration::from_secs(4)
                {
                    #[cfg(windows)]
                    video_log(format!(
                        "restart gen={generation} reason=rate encoded={encoded_rate} budget={}",
                        link.budget
                    ));
                    encoder = None;
                }
            }
            _ => (),
        }
        // Native VideoToolbox and AMF children handle rate and IDR requests in place.
        if let Some(process) = encoder.as_mut() {
            if let Some(pipe) = process.0.stdin.as_mut() {
                #[cfg(target_os = "macos")]
                if long_gop != link.longer_interval() {
                    long_gop = link.longer_interval();
                    let _ = pipe.write_all(&[if long_gop { 1 } else { 2 }]);
                }
                if recovery.pending.is_some()
                    && last_key_request.is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
                {
                    let _ = pipe.write_all(&[0]);
                    recovery.pending = None;
                    last_key_request = Some(Instant::now());
                }
                if link.budget != encoded_rate
                    && last_adjust.elapsed() >= Duration::from_millis(250)
                {
                    if pipe.write_all(&[link.budget]).is_ok() {
                        encoded_rate = link.budget;
                        adjustments += 1;
                    }
                    last_adjust = Instant::now();
                }
            } else if !cfg!(target_os = "macos") && recovery.expired(Instant::now()) {
                #[cfg(windows)]
                video_log(format!("restart gen={generation} reason=idr_timeout"));
                encoder = None;
            }
        }
        if telemetry.elapsed() >= Duration::from_secs(5) {
            #[cfg(windows)]
            {
                let mut quantile = |field: fn(&(u64, u64, u64)) -> u64, pct: usize| {
                    timings.sort_unstable_by_key(field);
                    timings.get(timings.len() * pct / 100).map_or(0, field)
                };
                let gap = quantile(|t| t.0, 50);
                let gap95 = quantile(|t| t.0, 95);
                let gap99 = quantile(|t| t.0, 99);
                let queue = quantile(|t| t.1, 95);
                let send = quantile(|t| t.2, 95);
                // A single stalled write disappears even at p99 in a five-second window.
                let (worst, queued, sending) = timings.iter().fold((0, 0, 0), |(g, q, s), t| {
                    (g.max(t.0), q.max(t.1), s.max(t.2))
                });
                let (lag, peak, cuts) = link.take_pressure_stats();
                video_log(format!("stats gen={generation} fps={:.1} peak_bytes={peak_bytes} pipe_gap_us={gap} pipe_p95_us={gap95} pipe_p99_us={gap99} worst={worst} queue_p95_us={queue} send_p95_us={send} queue_max_us={queued} send_max_us={sending} ack_ms={:.1} peak_ack_ms={peak:.1} lag={lag} cuts={cuts} loss={losses} keys={keys} refresh={refreshes} budget={} udp={}",frames as f64/telemetry.elapsed().as_secs_f64(),link.ack_delay_ms(),link.budget,link.udp));
                peak_bytes = 0;
                timings.clear();
            }
            eprintln!("capture_stats generation={generation} frames={frames} keys={keys} refresh={refreshes} loss={losses} rate_changes={adjustments} encoded={encoded_rate} budget={} udp={}",link.budget,link.udp);
            telemetry = Instant::now();
            (frames, keys, refreshes, losses, adjustments) = (0, 0, 0, 0, 0);
        }
        if encoder.is_some() && last_frame.elapsed() > Duration::from_secs(5) {
            eprintln!("capture_end generation={generation} reason=no_frame");
            if high {
                requested_high = false;
            } else {
                choices.remove(0);
            }
            encoder = None;
        }
        if sync && check.elapsed() >= clip_interval {
            check = Instant::now();
            // 在视频线程先检查版本号。内容未变化时，
            // 无需生成文本或调用剪贴板提供方。
            #[cfg(target_os = "macos")]
            {
                let revision = platform::clip_revision();
                if clip_revision.replace(revision) == Some(revision) {
                    continue;
                }
            }
            let now = platform::clipboard();
            if now != last_text {
                if let Some(text) = &now {
                    let mut header = seq.to_vec();
                    header.push(b'T');
                    send(out, CLIP, &header, text.as_bytes())?;
                }
                last_text = now;
            }
        }
    }
    Ok(())
}

#[test]
fn local_relay_checks_both_peers() {
    for (kind, secret) in [(0, 7), (1, 7), (0, 9)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap();
        let t = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            local_auth(&mut peer, &[7; 32], None)
        });
        let mut s = TcpStream::connect(port).unwrap();
        let res = local_auth(&mut s, &[secret; 32], Some(kind));
        let server = t.join().unwrap();
        if secret == 7 {
            assert_eq!(res.unwrap(), kind);
            assert_eq!(server.unwrap(), kind);
        } else {
            assert!(server.is_err() && res.is_err());
        }
    }
}

#[test]
fn portable_drag_roundtrip() -> Result<()> {
    let root =
        std::env::temp_dir().join(format!("dl-drop-{:032x}", u128::from_be_bytes(random()?)));
    let src = root.join("src/目录");
    let dest = root.join("dest");
    fs::create_dir_all(src.join("empty"))?;
    fs::create_dir_all(&dest)?;
    fs::write(src.join("file.txt"), b"desklink")?;
    let owner = Arc::new(Owner {
        id: "test".into(),
        file_key: random()?,
        stop: false.into(),
        offers: Default::default(),
    });
    let slot = Arc::new(Mutex::new(Some(owner.clone())));
    let run = |req: &[u8]| -> Result<Vec<u8>> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let mut s = TcpStream::connect(l.local_addr()?)?;
        let (server, _) = l.accept()?;
        let slot = slot.clone();
        let dest = dest.clone();
        let task = thread::spawn(move || {
            files_at(server, &slot, |xy| {
                ensure!(xy == [12, 32]);
                Ok(dest)
            })
        });
        s.write_all(&owner.file_key)?;
        s.write_all(req)?;
        s.shutdown(Shutdown::Write)?;
        let mut data = vec![];
        let read = s.read_to_end(&mut data);
        task.join().unwrap()?;
        read?;
        Ok(data)
    };
    let mut put = vec![4, 0, 0, 0, 0, 0, 12, 0, 32];
    let mut cb = |_, _, _, _| Ok(());
    send_files(&mut put, &[src], 0, &mut cb)?;
    assert!(run(&put).is_err());
    assert_eq!(dest.read_dir()?.count(), 0);
    owner
        .offers
        .enabled
        .store(true, std::sync::atomic::Ordering::Release);
    assert_eq!(run(&put)?, b"OK\x03");
    let Cmd::Drag(token, names) = owner.offers.offer(vec![dest.join("目录")])? else {
        unreachable!()
    };
    assert_eq!(names, ["目录/"]);
    let mut get = vec![3, 0, 0, 0, 0];
    get.extend(token.to_be_bytes());
    get.extend([0, 0]);
    receive_drop(&mut &run(&get)?[..], &root, &names[0], &mut cb)?;
    assert!(root.join("目录/empty").is_dir());
    assert_eq!(fs::read(root.join("目录/file.txt"))?, b"desklink");
    assert!(run(&get).is_err());
    owner.stop.store(true, std::sync::atomic::Ordering::Release);
    assert!(run(&put).is_err());
    fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn encoder_window_coalesces_refresh_and_ignores_idle_rate_changes() {
    let now = Instant::now();
    let mut window = EncoderWindow::new(now);
    window.request(now);
    window.request(now + Duration::from_millis(400));
    assert!(!window.expired(now + Duration::from_millis(500)));
    assert!(window.expired(now + Duration::from_millis(860)));
    window.pending = None;
    assert!(!window.expired(now + Duration::from_secs(2)));
    for i in 1..=8 {
        assert!(!window.sample(now + Duration::from_secs(i), 500_000, 75, 42));
    }
    assert!(!window.sample(now + Duration::from_secs(9), 6_000_000, 75, 42));
    assert!(window.sample(now + Duration::from_secs(10), 6_000_000, 75, 42));
}
