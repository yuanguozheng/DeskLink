//! Runs in the logged-in user's interactive session. SSH launches only the
//! local relay so the capture process never lives in a Windows service session.
pub(crate) mod video;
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
    net::{Shutdown, TcpListener, TcpStream, UdpSocket},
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
fn endpoint() -> Result<PathBuf> {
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
    let bytes = fs::read(endpoint()?).context("请在主机当前桌面启动 DeskLink Server")?;
    ensure!(bytes.len() == 34, "invalid endpoint");
    let mut s = TcpStream::connect(("127.0.0.1", be16(&bytes)))?;
    local_auth(&mut s, bytes[2..].try_into()?, Some(u8::from(files)))?;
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
    let path = endpoint()?;
    if let Ok(old) = fs::read(&path) {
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
    thread::spawn(move || {
        if let Err(e) = crate::direct::serve(port) {
            eprintln!("DeskLink: {e}");
            std::process::exit(1);
        }
    });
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
            Ok(1) => {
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
    }
}
enum Event {
    Command(Cmd),
    Clip(u8, Vec<u8>),
    Frame(u64, Frame),
    End(u64),
    Closed,
}
fn capture(
    tx: &SyncSender<Event>,
    size: (u16, u16),
    name: &str,
    rate: u8,
    id: u64,
) -> Result<video::Process> {
    let hevc = name.starts_with("hevc");
    let native = name.ends_with("_sck");
    let mut p = video::start(size, name, rate)?;
    let r = p.0.stdout.take().unwrap();
    let t = tx.clone();
    thread::spawn(move || {
        if let Err(e) = video::receive(r, hevc, size, native, |f| {
            t.send(Event::Frame(id, f)).is_ok()
        }) {
            eprintln!("encoder {e}");
        }
        let _ = t.send(Event::End(id));
    });
    Ok(p)
}
fn desktop(s: &mut TcpStream, out: &Output, owner: &Owner) -> Result<()> {
    let key = random()?;
    let sock = UdpSocket::bind("0.0.0.0:0").ok();
    if let Some(u) = &sock {
        u.set_nonblocking(true)?
    }
    let port = sock
        .as_ref()
        .and_then(|u| u.local_addr().ok())
        .map_or(0, |a| a.port());
    let mut link = Link::new(sock, &key);
    out.lock().unwrap().write_all(MAGIC)?;
    control(
        out,
        &Cmd::Hello {
            key,
            file_key: owner.file_key,
            drop_target: true,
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
        upload_drop,
        ..
    } = serde_json::from_slice(&b)?
    else {
        bail!("start")
    };
    owner
        .offers
        .enabled
        .store(drag || upload_drop, std::sync::atomic::Ordering::Release);
    let mut source = drag.then(drops::Source::default);
    let mut offered = false;
    link.configure(limit, dynamic);
    link.burst = burst;
    link.trace = trace;
    let (tx, rx) = mpsc::sync_channel(6);
    let mut r = s.try_clone()?;
    let input_tx = tx.clone();
    thread::spawn(move || {
        while let Ok((k, b)) = read(&mut r) {
            let ev = match k {
                CONTROL => {
                    if let Ok(c) = serde_json::from_slice(&b) {
                        Event::Command(c)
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
    let mut sync = false;
    let mut last_text = None;
    let mut seq = [0u8; 4];
    let mut check = Instant::now();
    let size = platform::size();
    ensure!(size.0 >= 2 && size.1 >= 2, "无法获取主显示器尺寸");
    let mut choices = platform::encoders(codec == "hevc");
    let mut generation = 0;
    let mut prev = None;
    let mut last_restart = Instant::now();
    let mut encoder = None;
    let mut encoded_rate = link.budget;
    let mut last_frame = Instant::now();
    let mut last_key_request = None::<Instant>;
    let mut pending_key = false;
    let mut last_adjust = Instant::now();
    let mut want_hevc = codec == "hevc";
    let mut telemetry = Instant::now();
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
        if input.buttons[1] && !offered {
            if let Some(paths) = source.as_mut().and_then(|d| d.poll(input.last.into())) {
                offered = true;
                match owner.offers.offer(paths) {
                    Ok(msg) => control(out, &msg)?,
                    Err(e) => control(out, &Cmd::Status(e.to_string()))?,
                }
            }
        }
        if encoder.is_none() {
            let name = *choices
                .first()
                .context("采集失败，请检查录屏授权、FFmpeg 和编码器")?;
            generation += 1;
            encoded_rate = link.budget;
            eprintln!(
                "capture {}x{} {name} {encoded_rate}M generation={generation}",
                size.0, size.1
            );
            pending_key = false;
            last_key_request = None;
            encoder = Some(capture(&tx, size, name, encoded_rate, generation)?);
            last_restart = Instant::now();
            last_frame = last_restart;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Closed | Event::Command(Cmd::Quit)) => break,
            Ok(Event::Command(c)) => match c {
                Cmd::Key(k, b) => input.key(k, b),
                Cmd::Mouse(x, y, k, b) if k <= 7 => {
                    if k > 0 && k < 4 {
                        input.buttons[k as usize] = b;
                    }
                    if k == 1 {
                        offered = false;
                        if let Some(d) = source.as_mut() {
                            d.press(b);
                        }
                    }
                    input.last = (x, y);
                    platform::mouse(x, y, k, b)
                }
                Cmd::Release => {
                    if let Some(d) = source.as_mut() {
                        d.press(false);
                    }
                    input = Input::default();
                }
                Cmd::Rate(n) => {
                    link.manual(n);
                    if !cfg!(target_os = "macos") && link.budget != encoded_rate {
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
                Cmd::Ack(i) => link.ack(i, Instant::now()),
                Cmd::Probe => link.probe(),
                Cmd::Missing(i, v) => link.repair(out, i, v)?,
                Cmd::Loss => {
                    link.fallback();
                    losses += 1;
                    pending_key = true;
                }
                Cmd::Refresh => {
                    refreshes += 1;
                    pending_key = true;
                }
                Cmd::Sync(v) => {
                    sync = v;
                    last_text = if v { platform::clipboard() } else { None };
                    seq = [0; 4];
                }
                Cmd::Copy(select) => {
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
            Ok(Event::Clip(k, b)) => {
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
                choices.remove(0);
                encoder = None;
            }
            Ok(Event::Frame(id, f)) if id == generation => {
                last_frame = Instant::now();
                frames += 1;
                if f.m.key {
                    keys += 1;
                    pending_key = false;
                }
                let codec = if f.m.hevc { "hevc" } else { "fast" };
                link.send_frame(out, f, |due| {
                    thread::sleep(due.saturating_duration_since(Instant::now()))
                })?;
                let mode = (codec, link.budget, link.udp);
                if prev != Some(mode) {
                    control(out, &Cmd::Mode(codec.into(), link.budget, link.udp))?;
                    prev = Some(mode);
                }
                if !cfg!(target_os = "macos")
                    && last_restart.elapsed() > Duration::from_secs(4)
                    && link.budget.abs_diff(encoded_rate) >= encoded_rate / 3
                {
                    encoder = None;
                }
            }
            _ => (),
        }
        // 原生采集通过控制管道更新 VT 属性，丢帧和调码率均不重开屏幕流。
        if let Some(process) = encoder.as_mut() {
            if let Some(pipe) = process.0.stdin.as_mut() {
                if pending_key
                    && last_key_request.is_none_or(|t| t.elapsed() >= Duration::from_millis(250))
                {
                    let _ = pipe.write_all(&[0]);
                    pending_key = false;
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
            } else if !cfg!(target_os = "macos")
                && pending_key
                && last_restart.elapsed() > Duration::from_millis(400)
            {
                encoder = None;
            }
        }
        if telemetry.elapsed() >= Duration::from_secs(5) {
            eprintln!("capture_stats generation={generation} frames={frames} keys={keys} refresh={refreshes} loss={losses} rate_changes={adjustments} encoded={encoded_rate} budget={} udp={}",link.budget,link.udp);
            telemetry = Instant::now();
            (frames, keys, refreshes, losses, adjustments) = (0, 0, 0, 0, 0);
        }
        if encoder.is_some() && last_frame.elapsed() > Duration::from_secs(5) {
            eprintln!("capture_end generation={generation} reason=no_frame");
            choices.remove(0);
            encoder = None;
        }
        if sync && check.elapsed() >= Duration::from_millis(350) {
            check = Instant::now();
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
