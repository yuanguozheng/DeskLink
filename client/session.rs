use crate::{direct, files::*, video::*, wire::*};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    net::{ToSocketAddrs, UdpSocket},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub fn setting(name: &str) -> String {
    std::env::var(format!("DESKLINK_{name}"))
        .or_else(|_| std::env::var(format!("X870_{name}")))
        .unwrap_or_default()
}
// Prefixes select a fixed remote entry point, never a caller-supplied command.
fn destination(s: &str) -> (&str, Option<&'static str>) {
    if let Some(h) = s.strip_prefix("win://") {
        (h, Some(r".\DeskLink\DeskLink.exe"))
    } else if let Some(h) = s.strip_prefix("mac://") {
        (
            h,
            Some("exec ./DeskLink/DeskLink.app/Contents/MacOS/DeskLink"),
        )
    } else {
        (s.strip_prefix("ssh://").unwrap_or(s), None)
    }
}
// SSH accepts a login name. UDP needs only the network address.
fn udp_host(destination: &str) -> &str {
    let destination = self::destination(destination).0;
    destination.split_once('@').map_or(destination, |(_, h)| h)
}
fn bare_address(host: &str) -> bool {
    !host.starts_with("ssh://")
        && !host.contains('@')
        && destination(host).1.is_none()
        && std::env::var_os("DESKLINK_SSH").is_none()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Direct,
    Ssh,
    AutoSsh,
}
impl Route {
    fn initial(host: &str) -> Self {
        if !bare_address(host) {
            Self::Ssh
        } else if host.contains("]:") || host.matches(':').count() == 1 {
            Self::Direct
        } else {
            Self::AutoSsh
        }
    }
}
pub fn hosts(list: &str) -> Result<Vec<String>> {
    let mut out = vec![];
    for s in list
        .lines()
        .flat_map(|l| l.split('#').next().unwrap().split(','))
    {
        let full = s.trim();
        let (destination, _) = destination(full);
        if full.is_empty() {
            continue;
        }
        let valid = |v: &str| {
            !v.is_empty()
                && !v.starts_with(['-', '.'])
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if let Some((user, _)) = destination.split_once('@') {
            ensure!(
                user.len() <= 255 && valid(user),
                "SSH 用户名无效，请使用 用户名@主机 或 SSH 别名"
            );
        }
        let raw = destination.split_once('@').map_or(destination, |(_, h)| h);
        let explicit_port = raw.contains("]:") || raw.matches(':').count() == 1;
        let (_, port) = direct::target(raw)?;
        // 保留别名大小写和显式端口，host:49215 也表示指定直连。
        let base = if explicit_port {
            raw.rsplit_once(':').unwrap().0
        } else {
            raw
        };
        let h = base
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(base);
        let ip = if let Some((a, z)) = h.split_once('%') {
            a.parse::<std::net::Ipv6Addr>().is_ok() && valid(z)
        } else {
            h.parse::<std::net::IpAddr>().is_ok()
        };
        let numeric =
            h.matches('.').count() == 3 && h.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        ensure!(
            h.len() <= 255 && (ip || (!numeric && valid(h))),
            "请输入有效的 IP 或主机名"
        );
        let addr = if explicit_port {
            if h.contains(':') {
                format!("[{h}]:{port}")
            } else {
                format!("{h}:{port}")
            }
        } else {
            h.to_owned()
        };
        let prefix = &full[..full.len() - raw.len()];
        let target = format!("{prefix}{addr}");
        if !out.contains(&target) {
            out.push(target)
        }
    }
    ensure!(!out.is_empty(), "请至少输入一个地址");
    Ok(out)
}
#[derive(Clone)]
pub struct Options {
    pub addr: String,
    pub mode: String,
    pub codec: String,
    pub limit: u8,
    pub dynamic: bool,
    pub tcp: bool,
    pub sync: bool,
    pub direct: bool,
    pub probe: u32,
    pub high_refresh: bool,
    pub scroll: bool,
}
impl Options {
    pub fn parse() -> Result<Self> {
        let configured = ["DESKLINK_HOSTS", "DESKLINK_HOST", "X870_HOSTS", "X870_HOST"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()));
        let direct = configured.is_some();
        let addr = configured.unwrap_or_default();
        let rate = setting("MBPS");
        let limit = if rate.is_empty() { 75 } else { rate.parse()? };
        ensure!((8..=160).contains(&limit), "码率范围 8–160 Mbps");
        let mut o = Self {
            addr,
            mode: "auto".into(),
            codec: "hevc".into(),
            limit,
            dynamic: rate.is_empty(),
            tcp: false,
            sync: setting("CLIPBOARD") != "0",
            direct,
            probe: 0,
            high_refresh: false,
            scroll: setting("SCROLL") != "0",
        };
        #[cfg(not(target_os = "android"))]
        let mut mcp = None;
        let mut args = std::env::args().skip(1);
        while let Some(s) = args.next() {
            match s.as_str() {
                #[cfg(not(target_os = "android"))]
                "--mcp" | "--mcp-control" => {
                    ensure!(mcp.is_none(), "one MCP mode only");
                    mcp = Some(s == "--mcp-control");
                }
                "--host" => {
                    o.addr = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("--host 后需要 IP 或主机名"))?;
                    o.direct = true
                }
                "--connect" => o.direct = true,
                "tcp" => o.tcp = true,
                "--probe" => {
                    o.probe = args.next().unwrap_or("120".into()).parse()?;
                    ensure!(o.probe > 0, "frames");
                    o.direct = true;
                    o.sync = false
                }
                "fast" | "cpu" | "hevc" | "va" => o.codec = s,
                "auto" | "keep" | "landscape" | "portrait" => o.mode = s,
                _ if s.starts_with("--host=") => {
                    o.addr = s[7..].into();
                    o.direct = true
                }
                _ if s.starts_with("-psn_") => (),
                _ => bail!("未知参数 {s}"),
            }
        }
        #[cfg(not(target_os = "android"))]
        if let Some(control) = mcp {
            ensure!(
                o.direct
                    && hosts(&o.addr)?.len() == 1
                    && o.probe == 0
                    && setting("UI_PROBE").is_empty()
                    && setting("TRACE") != "1",
                "MCP 需要单个 --host 地址，不支持探测或跟踪模式"
            );
            crate::agent::configure(&o.addr, control)?;
            o.sync = false;
            if o.mode == "auto" {
                o.mode = "keep".into();
            }
        }
        if o.direct {
            hosts(&o.addr)?;
        }
        #[cfg(not(target_os = "android"))]
        if !o.direct {
            o.addr = direct::recent().unwrap_or_default();
        }
        Ok(o)
    }
}
pub enum Update {
    #[cfg(target_os = "android")]
    Channel(String, std::os::unix::net::UnixStream),
    #[cfg(target_os = "android")]
    FileAccess(String, [u8; 32]),
    #[cfg(target_os = "macos")]
    Target(String),
    Password(String, Sender<Option<String>>),
    #[cfg(target_os = "android")]
    Platform(bool),
    Busy(String, String, Sender<bool>),
    Mode(String, u8, bool),
    Info(String),
    Closed(String),
    Recovering(bool),
    VideoActivity(u32, Instant),
    Clipboard(bool, Vec<u8>),
    Sound(Vec<u8>),
    FilesDone(String),
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", feature = "linux-gui")
    ))]
    Drag(u64, Vec<String>),
}
pub enum Action {
    #[cfg(not(target_os = "android"))]
    Agent(crate::agent::Batch),
    Cmd(Cmd),
    Data(u8, Vec<u8>),
    Files(Option<Vec<PathBuf>>),
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", feature = "linux-gui")
    ))]
    Fetch(Promise, Sender<bool>),
    #[cfg(any(
        windows,
        target_os = "macos",
        all(target_os = "linux", feature = "linux-gui")
    ))]
    DropFiles(Vec<PathBuf>, [u16; 2]),
    Cancel,
}
#[cfg(any(target_os = "android", test))]
#[path = "android/queue.rs"]
mod android_queue;
#[cfg(target_os = "android")]
use android_queue::{FrameReceiver, FrameSender};
#[cfg(not(target_os = "android"))]
type FrameSender = SyncSender<Frame>;
#[cfg(not(target_os = "android"))]
type FrameReceiver = Receiver<Frame>;

pub struct Client {
    pub tx: Sender<Action>,
    pub updates: Receiver<Update>,
    pub frames: FrameReceiver,
}
impl Client {
    pub fn open(o: Options) -> Self {
        let (tx, actions) = mpsc::channel();
        #[cfg(not(target_os = "android"))]
        crate::agent::start(tx.clone());
        let (u, updates) = mpsc::channel();
        #[cfg(target_os = "android")]
        let (f, frames) = android_queue::frame_channel();
        #[cfg(not(target_os = "android"))]
        let (f, frames) = mpsc::sync_channel(5);
        thread::spawn(move || {
            let result = connect(o, actions, u.clone(), f);
            let _ = u.send(Update::Closed(
                result.err().map(|e| e.to_string()).unwrap_or_default(),
            ));
        });
        Self {
            tx,
            updates,
            frames,
        }
    }
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(Action::Cmd(c));
    }
}
struct Ssh(Child);
impl Drop for Ssh {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[cfg(test)]
fn ssh(host: &str) -> Command {
    ssh_session(host, false)
}
fn ssh_session(host: &str, retry: bool) -> Command {
    #[cfg(windows)]
    let ssh = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into()))
        .join("System32/OpenSSH/ssh.exe");
    #[cfg(not(windows))]
    let ssh = PathBuf::from("/usr/bin/ssh");
    let mut c = Command::new(
        std::env::var_os("DESKLINK_SSH")
            .map(PathBuf::from)
            .unwrap_or(ssh),
    );
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // OpenSSH 是控制台程序，桌面和独立文件通道均不创建命令行窗口。
        c.creation_flags(0x08000000);
    }
    let auto = Route::initial(host) == Route::AutoSsh;
    let (host, bridge) = destination(host);
    // OpenSSH 接受独立的 -p 参数。只有显式端口才覆盖用户 SSH 配置。
    let (prefix, addr) = host
        .split_once('@')
        .map_or(("", host), |(_, h)| (&host[..host.len() - h.len()], h));
    let plain;
    let host = if addr.contains("]:") || addr.matches(':').count() == 1 {
        let (name, port) = addr.rsplit_once(':').unwrap();
        c.args(["-p", port]);
        plain = format!("{prefix}{}", name.trim_matches(['[', ']']));
        &plain
    } else {
        host
    };
    if auto {
        // 自动连接只尝试已有密钥，不登记新主机、转发本地端口或打开密码对话框。
        c.args([
            "-o",
            "PreferredAuthentications=publickey",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "UpdateHostKeys=no",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "PermitLocalCommand=no",
        ])
        .env("SSH_ASKPASS_REQUIRE", "never")
        .stderr(Stdio::null());
    }
    if retry || auto {
        // Never prompt for credentials in the background.
        c.args(["-o", "BatchMode=yes"]);
    }
    c.args([
        "-T",
        "-o",
        if auto {
            "ConnectTimeout=2"
        } else {
            "ConnectTimeout=4"
        },
        "-o",
        "ConnectionAttempts=1",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "Compression=no",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "--",
        host,
    ]);
    c.arg(bridge.unwrap_or("exec"));
    c.stdin(Stdio::piped()).stdout(Stdio::piped());
    c
}
fn remote(bin: &str) -> String {
    format!("~/.local/opt/desklink-rs/{bin}")
}
pub struct Promise {
    pub token: u64,
    pub index: u16,
    pub name: String,
    pub destination: PathBuf,
}
#[cfg(any(windows, all(target_os = "linux", feature = "linux-gui")))]
pub(crate) fn fetch(
    tx: &Sender<Action>,
    dir: PathBuf,
    token: u64,
    names: Vec<String>,
) -> Result<()> {
    for (index, name) in names.into_iter().enumerate() {
        let (reply, wait) = mpsc::channel();
        let file = Promise {
            token,
            index: index as u16,
            name,
            destination: dir.clone(),
        };
        tx.send(Action::Fetch(file, reply))
            .map_err(|_| anyhow::anyhow!("连接已结束"))?;
        ensure!(wait.recv().unwrap_or(false), "拖出未完成");
    }
    Ok(())
}

fn split_transfer(
    event: Action,
    _drop_target: bool,
) -> (Action, Option<(Promise, Sender<bool>)>, Option<[u16; 2]>) {
    match event {
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", feature = "linux-gui")
        ))]
        Action::Fetch(file, reply) => (Action::Files(None), Some((file, reply)), None),
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", feature = "linux-gui")
        ))]
        Action::DropFiles(paths, xy) => {
            (Action::Files(Some(paths)), None, _drop_target.then_some(xy))
        }
        other => (other, None, None),
    }
}
fn transfer(
    endpoint: (String, Route),
    ticket: String,
    key: [u8; 32],
    paths: Option<Vec<PathBuf>>,
    promise: Option<Promise>,
    point: Option<[u16; 2]>,
    ui: Sender<Update>,
    cancel: Arc<AtomicBool>,
) -> Result<u8> {
    let (host, route) = endpoint;
    let rate = setting("FILE_MBPS").parse::<u32>().unwrap_or(870).min(2500);
    let (_guard, mut r, mut w): (Box<dyn Send>, direct::Input, direct::Sink) =
        if route == Route::Direct {
            let (guard, r, w, _) = direct::dial(&host, &ticket, true, || None)?;
            (Box::new(guard), r, w)
        } else {
            let mut c = ssh_session(&host, false);
            if destination(&host).1.is_some() {
                c.arg("--bridge-files");
            } else {
                c.arg(remote("desklink-media")).args(["files", &ticket]);
            }
            let mut p = Ssh(c.spawn()?);
            let w = p.0.stdin.take().unwrap();
            let r = p.0.stdout.take().unwrap();
            (Box::new(p), Box::new(r), Box::new(w))
        };
    w.write_all(&key)?;
    w.write_all(&[if promise.is_some() {
        3
    } else if point.is_some() {
        4
    } else if paths.is_some() {
        1
    } else {
        2
    }])?;
    w.write_all(&rate.to_be_bytes())?;
    if let Some([x, y]) = point {
        w.write_all(&x.to_be_bytes())?;
        w.write_all(&y.to_be_bytes())?;
    }
    let (tx, rx) = mpsc::channel();
    let stopped = cancel.clone();
    thread::spawn(move || {
        let mut last = Instant::now();
        let mut report = |i: usize, n: usize, d: u64, total: u64| {
            ensure!(!stopped.load(Ordering::Relaxed), "已取消");
            if last.elapsed() > Duration::from_millis(200) {
                let _ = ui.send(Update::Info(format!(
                    "文件 {i}/{n} · {:.1}/{:.1} MiB",
                    d as f64 / 1048576.,
                    total as f64 / 1048576.
                )));
                last = Instant::now()
            }
            Ok(())
        };
        let job = (|| -> Result<u8> {
            if let Some(file) = promise {
                w.write_all(&file.token.to_be_bytes())?;
                w.write_all(&file.index.to_be_bytes())?;
                w.flush()?;
                #[cfg(any(windows, target_os = "linux"))]
                receive_drop(&mut r, &file.destination, &file.name, &mut report)?;
                #[cfg(not(any(windows, target_os = "linux")))]
                receive_promise(&mut r, &file.destination, &file.name, &mut report)?;
            } else if let Some(list) = paths {
                send_files(&mut w, &list, rate, &mut report)?;
                let mut ack = [0; 2];
                r.read_exact(&mut ack)?;
                ensure!(&ack == b"OK", "文件校验失败");
                if point.is_some() {
                    let mut result = [0];
                    r.read_exact(&mut result)?;
                    return Ok(result[0]);
                }
            } else {
                let names = receive_files(&mut r, &downloads()?, &mut report)?;
                ensure!(!names.is_empty(), "已取消")
            }
            Ok(0)
        })();
        let _ = tx.send(job);
    });
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消")
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(v) => return v,
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("文件通道已关闭"),
            _ => (),
        }
    }
}
enum Incoming {
    Message(u8, Vec<u8>),
    Part(u32, u16, Vec<u8>),
    End,
    ReadError(anyhow::Error),
}
fn udp(
    #[cfg(target_os = "macos")] wired: Option<(std::net::IpAddr, u32)>,
    host: String,
    port: u16,
    key: [u8; 32],
    tx: SyncSender<Incoming>,
    out: Output,
    auto: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
) -> Result<()> {
    let name = direct::target(udp_host(&host))?.0;
    let addr = (name.as_str(), port)
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| anyhow::anyhow!("UDP 地址不可用"))?;
    #[cfg(target_os = "macos")]
    let addr = wired.map_or(addr, |(ip, _)| std::net::SocketAddr::new(ip, port));
    let s = UdpSocket::bind(if addr.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    })?;
    #[cfg(unix)]
    unsafe {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "macos")]
        if let Some((_, index)) = wired {
            let (level, opt) = if addr.is_ipv6() {
                (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
            } else {
                (libc::IPPROTO_IP, libc::IP_BOUND_IF)
            };
            if libc::setsockopt(s.as_raw_fd(), level, opt, (&index as *const u32).cast(), 4) != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        let size: i32 = 4 << 20;
        libc::setsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVBUF,
            (&size as *const i32).cast(),
            4,
        );
    }
    s.set_read_timeout(Some(Duration::from_millis(80)))?;
    let (mut send_key, mut receive_key) = (Datagram::new(&key, 2), Datagram::new(&key, 1));
    let mut b = [0u8; 1280];
    let mut probe = Instant::now();
    let mut ok = 0u64;
    while alive.load(Ordering::Relaxed) {
        if probe <= Instant::now() && auto.load(Ordering::Relaxed) {
            let _ = send_key.transmit(&s, addr, 0, 0, &[]);
            probe = Instant::now() + Duration::from_millis(if ok < 3 { 60 } else { 300 });
        }
        if let Ok((n, _)) = s.recv_from(&mut b) {
            if let Some((id, i, chunk)) = receive_key.open(&mut b[..n]) {
                if id == 0 {
                    ok += 1;
                    if ok >= 3 {
                        control(&out, &Cmd::Probe)?
                    }
                } else if tx.send(Incoming::Part(id, i, chunk.to_vec())).is_err() {
                    break;
                }
            }
        }
    }
    Ok(())
}
fn greet<R: Read + Send + 'static>(r: R) -> Result<(R, Cmd)> {
    greet_with_timeout(r, Duration::from_secs(15))
}
fn greet_with_timeout<R: Read + Send + 'static>(mut r: R, timeout: Duration) -> Result<(R, Cmd)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut magic = [0; MAGIC.len()];
        if r.read_exact(&mut magic).is_ok() && magic == MAGIC {
            if let Ok((CONTROL, json)) = read(&mut r) {
                if let Ok(cmd) = serde_json::from_slice::<Cmd>(&json) {
                    let _ = tx.send((r, cmd));
                }
            }
        }
    });
    Ok(rx.recv_timeout(timeout)?)
}
// Only persist preferences. Input, clipboard and file actions belong to the
// connection on which they were issued and must never be replayed.
struct Controls {
    actions: Receiver<Action>,
    options: Options,
    audio: bool,
    quit: bool,
}
impl Controls {
    fn remember(&mut self, action: &Action) -> bool {
        if let Action::Cmd(c) = action {
            let o = &mut self.options;
            match c {
                Cmd::HighRefresh(v) => o.high_refresh = *v,
                Cmd::Rotate(d) => o.mode.clone_from(d),
                Cmd::Rate(n) => {
                    o.limit = *n;
                    o.dynamic = false;
                }
                Cmd::Codec(c) => o.codec.clone_from(c),
                Cmd::NoScroll => o.scroll = false,
                Cmd::Sync(v) => o.sync = *v,
                Cmd::Audio(v) => self.audio = *v,
                Cmd::Auto(v) => o.tcp = !v,
                Cmd::Quit => self.quit = true,
                _ => return false,
            }
            true
        } else {
            false
        }
    }
    fn start(&self, out: &Output) -> Result<()> {
        let o = &self.options;
        let mode = if o.mode == "auto" {
            "landscape".to_owned()
        } else {
            o.mode.clone()
        };
        control(
            out,
            &Cmd::Start {
                mode,
                codec: o.codec.clone(),
                limit: o.limit,
                dynamic: o.dynamic,
                scroll: o.scroll,
                bands: o.scroll && setting("BANDS") != "0",
                trace: setting("TRACE") == "1",
                drag: cfg!(any(
                    windows,
                    target_os = "macos",
                    all(target_os = "linux", feature = "linux-gui")
                )),
                upload_drop: false,
                high_refresh: o.high_refresh,
                burst: cfg!(target_os = "macos") && setting("BURST") != "0",
            },
        )?;
        control(out, &Cmd::Auto(!o.tcp))?;
        // Apply the initial state before any queued user toggles, regardless of first-frame latency.
        if o.sync {
            control(out, &Cmd::Sync(true))?;
        }
        if self.audio {
            control(out, &Cmd::Audio(true))?;
        }
        Ok(())
    }
    fn offline(&mut self, wait: Duration) {
        let until = Instant::now() + wait;
        loop {
            match self
                .actions
                .recv_timeout(until.saturating_duration_since(Instant::now()))
            {
                Ok(event) => {
                    self.remember(&event);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => self.quit = true,
                Err(mpsc::RecvTimeoutError::Timeout) => break,
            }
            if self.quit {
                break;
            }
        }
    }
}
type Opened = (Box<dyn Send>, direct::Input, Output, Cmd);
fn open_ssh(host: &str, ticket: &str, retry: bool, _ui: &Sender<Update>) -> Result<Opened> {
    #[cfg(not(target_os = "android"))]
    let (p, r, out) = {
        let mut cmd = ssh_session(host, retry);
        if destination(host).1.is_some() {
            cmd.arg("--bridge");
        } else {
            cmd.arg(remote("desklink-video-session"))
                .args(["open", ticket, "49215"]);
        }
        let mut p = Ssh(cmd.spawn()?);
        let r = p.0.stdout.take().unwrap();
        let out = output(p.0.stdin.take().unwrap());
        (p, r, out)
    };
    // Android 由应用内 SSH 接管远端命令。每次重连都创建独立的双向管道。
    #[cfg(target_os = "android")]
    let (p, r, out) = {
        let command = match destination(host).1 {
            Some(bin) => format!("{bin} --bridge"),
            None => format!(
                "exec {} open {ticket} 49215",
                remote("desklink-video-session")
            ),
        };
        crate::android::channel(_ui, command)?
    };
    let timeout = if Route::initial(host) == Route::AutoSsh && !retry {
        5
    } else {
        15
    };
    let (r, greeting) = greet_with_timeout(r, Duration::from_secs(timeout))?;
    ensure!(
        matches!(greeting, Cmd::Hello { .. } | Cmd::Busy(..) | Cmd::Error(_)),
        "无效 SSH 桌面响应"
    );
    Ok((Box::new(p), Box::new(r), out, greeting))
}
const RETRY_WINDOW: Duration = Duration::from_secs(90);
fn connect(
    o: Options,
    actions: Receiver<Action>,
    ui: Sender<Update>,
    frames: FrameSender,
) -> Result<()> {
    let mut targets = hosts(&o.addr)?.into_iter();
    let mut state = Controls {
        actions,
        options: o,
        audio: false,
        quit: false,
    };
    let mut retry: Option<Instant> = None;
    let mut host = String::new();
    let mut route = Route::Direct;
    let mut attempt = 0;
    loop {
        if let Some(start) = retry {
            attempt += 1;
            // Android 长时间切到后台后仍需恢复，断开按钮通过 Quit 立即唤醒等待。
            let delay = if cfg!(target_os = "android") && start.elapsed() >= RETRY_WINDOW {
                15
            } else {
                attempt.min(4)
            };
            state.offline(Duration::from_secs(delay));
            if state.quit {
                return Ok(());
            }
            ensure!(
                cfg!(target_os = "android") || start.elapsed() < RETRY_WINDOW,
                "网络中断后 90 秒内未能恢复原桌面，请检查网络或已有连接"
            );
            eprintln!(
                "reconnect attempt={attempt} elapsed_ms={}",
                start.elapsed().as_millis()
            );
            let _ = ui.send(Update::Info(format!("正在重连原主机 · 第 {attempt} 次")));
        } else {
            host = targets
                .next()
                .context("无法连接，请检查主机地址、端口和共享状态")?;
            route = Route::initial(&host);
            #[cfg(target_os = "macos")]
            let _ = ui.send(Update::Target(host.clone()));
            #[cfg(not(target_os = "macos"))]
            let _ = ui.send(Update::Info(format!("正在连接 {host}")));
        }
        let ticket = format!("x870.{:08x}", u32::from_be_bytes(random()?));
        // 只有首次连接尚未收到协议响应时允许回退。Busy、拒绝和已建立的会话均锁定原通道。
        let ssh = if route != Route::Direct {
            match open_ssh(&host, &ticket, retry.is_some(), &ui) {
                Ok(session) => {
                    let _ = ui.send(Update::Info("SSH 已连接".into()));
                    Some(session)
                }
                Err(_) if retry.is_some() => continue,
                Err(_) if route == Route::AutoSsh => {
                    route = Route::Direct;
                    eprintln!("SSH unavailable, trying DeskLink direct");
                    None
                }
                Err(_) if !targets.as_slice().is_empty() => continue,
                Err(e) => return Err(e.context("SSH 连接失败，请检查密钥或远端启动器")),
            }
        } else {
            None
        };
        #[cfg(target_os = "macos")]
        let mut wired = None;
        let (p, mut r, out, mut greeting): Opened = if let Some(session) = ssh {
            session
        } else {
            let pipe = direct::dial(&host, &ticket, false, || {
                if retry.is_some() || state.options.probe > 0 {
                    return None;
                }
                let (tx, rx) = mpsc::channel();
                ui.send(Update::Password(
                    format!("连接 {host} · 请输入 DeskLink 共享密码"),
                    tx,
                ))
                .ok()?;
                rx.recv_timeout(Duration::from_secs(145)).ok().flatten()
            });
            let (guard, reader, writer, platform) = match pipe {
                Ok(pipe) => pipe,
                Err(e)
                    if retry.is_some()
                        && (e.downcast_ref::<std::io::Error>().is_some()
                            || e.to_string().starts_with("直连失败")) =>
                {
                    continue
                }
                Err(_) if retry.is_none() && !targets.as_slice().is_empty() => continue,
                Err(e) => return Err(e),
            };
            #[cfg(target_os = "macos")]
            {
                wired = direct::interface(&guard.0);
                if state.options.probe > 0 {
                    eprintln!("probe ethernet={}", wired.is_some());
                }
            }
            let name = match platform {
                1 => "Linux",
                2 => "Windows",
                _ => "macOS",
            };
            let _ = ui.send(Update::Info(format!("直连 · {name}")));
            #[cfg(target_os = "macos")]
            let _ = ui.send(Update::Target(match platform {
                2 => format!("win://{host}"),
                3 => format!("mac://{host}"),
                _ => host.clone(),
            }));
            #[cfg(target_os = "android")]
            let _ = ui.send(Update::Platform(platform == 1));
            if platform != 1 {
                state.options.mode = "keep".into();
            }
            let Ok((reader, greeting)) = greet(reader) else {
                continue;
            };
            (
                Box::new(guard),
                reader,
                output(std::io::BufWriter::with_capacity(4096, writer)),
                greeting,
            )
        };
        if let Cmd::Busy(peer, generation) = greeting {
            if retry.is_some() {
                // Old server may still be draining a dead SSH session.
                // Never send REPLACE during recovery, even for the same IP.
                eprintln!("reconnect waiting=busy");
                let _ = ui.send(Update::Info("桌面仍被占用，等待释放…".into()));
                continue;
            }
            ensure!(
                generation.len() == 32 && generation.bytes().all(|b| b.is_ascii_hexdigit()),
                "会话标识无效"
            );
            ensure!(
                state.options.probe == 0 && setting("UI_PROBE").is_empty(),
                "已有桌面连接，探测不会接管"
            );
            let (reply, decision) = mpsc::channel();
            if ui.send(Update::Busy(host.clone(), peer, reply)).is_err() {
                return Ok(());
            }
            match decision.recv_timeout(Duration::from_secs(55)) {
                Ok(true) => {
                    let mut w = out.lock().unwrap();
                    writeln!(w, "REPLACE {generation}")?;
                    w.flush()?;
                }
                Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Err(_) => bail!("接管确认已超时，未断开原连接"),
            }
            let _ = ui.send(Update::Info("正在等待原桌面恢复…".into()));
            (r, greeting) = greet(r).context("接管未完成，请重新连接")?;
        }
        let (key, file_key, port, _drop_target, refresh_switch) = match greeting {
            Cmd::Hello {
                key,
                file_key,
                port,
                drop_target,
                refresh_switch,
            } => (key, file_key, port, drop_target, refresh_switch),
            Cmd::Error(e)
                if retry.is_some()
                    && matches!(
                        e.as_str(),
                        "桌面服务正在切换或不可用，请稍后重试"
                            | "Windows 本机桌面尚未解锁或正在切换，请在登录后重试"
                    ) =>
            {
                continue
            }
            Cmd::Error(e) => bail!("{e}"),
            _ => bail!("桌面会话已变化，请重试"),
        };
        if retry.is_some() {
            state.offline(Duration::ZERO);
            if state.quit {
                return Ok(());
            }
        }
        if let Err(e) = state.start(&out) {
            if retry.is_some() && retryable(&e) {
                continue;
            }
            return Err(e);
        }
        #[cfg(target_os = "android")]
        {
            // 文件授权只属于本次已验证的桌面，每次重连都换新。
            let cmd = if route == Route::Direct {
                format!("direct:{ticket}")
            } else {
                match destination(&host).1 {
                    Some(bin) => format!("{bin} --bridge-files"),
                    None => format!("exec {} files {ticket}", remote("desklink-media")),
                }
            };
            let _ = ui.send(Update::FileAccess(cmd, file_key));
        }
        let (tx, rx) = mpsc::sync_channel(1024);
        let (alive, auto) = (
            Arc::new(AtomicBool::new(true)),
            Arc::new(AtomicBool::new(!state.options.tcp)),
        );
        if port > 0 {
            let (u, v, a, l, h) = (
                tx.clone(),
                out.clone(),
                auto.clone(),
                alive.clone(),
                host.clone(),
            );
            thread::spawn(move || {
                if let Err(e) = udp(
                    #[cfg(target_os = "macos")]
                    wired,
                    h,
                    port,
                    key,
                    u,
                    v,
                    a,
                    l,
                ) {
                    eprintln!("UDP unavailable: {e}")
                }
            });
        }
        let t = tx.clone();
        thread::spawn(move || loop {
            match read(&mut r) {
                Ok((k, b)) => {
                    if t.send(Incoming::Message(k, b)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    let _ = t.send(Incoming::ReadError(e));
                    return;
                }
            }
        });
        let (u, w, live) = (ui.clone(), out.clone(), alive.clone());
        let ready = Arc::new(AtomicBool::new(false));
        let active = ready.clone();
        let reconnecting = retry.is_some();
        let result = thread::scope(|scope| {
            let controls = &mut state;
            let host = host.clone();
            scope.spawn(move || {
                let mut cancel = Arc::new(AtomicBool::new(false));
                let busy = Arc::new(AtomicBool::new(false));
                while live.load(Ordering::Relaxed) {
                    let event = match controls.actions.recv_timeout(Duration::from_millis(200)) {
                        Ok(x) => x,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => Action::Cmd(Cmd::Quit),
                    };
                    let (event, promise, point) = split_transfer(event, _drop_target);
                    let persistent = controls.remember(&event);
                    if !live.load(Ordering::Acquire) {
                        break;
                    }
                    if reconnecting && !active.load(Ordering::Acquire) && !persistent {
                        continue;
                    }
                    let result = match event {
                        Action::Cmd(Cmd::Quit) => {
                            let _ = control(&w, &Cmd::Quit);
                            break;
                        }
                        Action::Cmd(Cmd::HighRefresh(_)) if !refresh_switch => Ok(()),
                        Action::Cmd(c) => {
                            if let Cmd::Auto(v) = c {
                                auto.store(v, Ordering::Relaxed)
                            }
                            control(&w, &c)
                        }
                        #[cfg(not(target_os = "android"))]
                        Action::Agent(batch) => batch.submit(&w),
                        Action::Data(k, data) => send(&w, k, &[], &data),
                        Action::Cancel => {
                            cancel.store(true, Ordering::Relaxed);
                            Ok(())
                        }
                        #[cfg(any(
                            windows,
                            target_os = "macos",
                            all(target_os = "linux", feature = "linux-gui")
                        ))]
                        Action::Fetch(..) => unreachable!(),
                        #[cfg(any(
                            windows,
                            target_os = "macos",
                            all(target_os = "linux", feature = "linux-gui")
                        ))]
                        Action::DropFiles(..) => unreachable!(),
                        Action::Files(paths) => {
                            // 新拖放不能静默取消正在写入的文件。Finder 的多条承诺由专用队列串行提交。
                            if busy.swap(true, Ordering::AcqRel) {
                                let _ = u.send(Update::FilesDone(
                                    "已有文件正在传输，请完成或取消后再拖放".into(),
                                ));
                                continue;
                            }
                            let working = busy.clone();
                            cancel = Arc::new(AtomicBool::new(false));
                            let (h, t, ui, flag) =
                                (host.clone(), ticket.clone(), u.clone(), cancel.clone());
                            thread::spawn(move || {
                                let (file, reply) = promise.unzip();
                                let promised = file.is_some();
                                let result = transfer(
                                    (h, route),
                                    t,
                                    file_key,
                                    paths,
                                    file,
                                    point,
                                    ui.clone(),
                                    flag,
                                );
                                working.store(false, Ordering::Release);
                                if let Some(reply) = reply {
                                    let _ = reply.send(result.is_ok());
                                }
                                let _ = ui.send(Update::FilesDone(match result {
                                    Ok(_) if promised => "文件已校验，已保存到拖放位置".into(),
                                    Ok(3) => "文件已校验，已保存到目标文件夹".into(),
                                    Ok(1) => "文件已交给 Linux 文件管理器".into(),
                                    Ok(2) => "文件已校验，已保存到远端桌面".into(),
                                    Ok(_) if point.is_some() => {
                                        "目标未接收拖放，已保存到远端 Downloads/DeskLink".into()
                                    }
                                    Ok(_) => "文件已校验，保存至 ~/Downloads/DeskLink".into(),
                                    Err(e) => e.to_string(),
                                }));
                            });
                            Ok(())
                        }
                    };
                    if result.is_err() {
                        break;
                    }
                }
                cancel.store(true, Ordering::Relaxed);
                let _ = tx.send(Incoming::End);
            });
            let result = receive(rx, frames.clone(), ui.clone(), &out, &ready, reconnecting);
            #[cfg(not(target_os = "android"))]
            crate::agent::invalidate();
            alive.store(false, Ordering::Release);
            // Closing SSH also releases any writer blocked in a full pipe. Join
            // the old action reader before handing its queue to the new session.
            drop(p);
            result
        });
        if state.quit {
            return Ok(());
        }
        let Err(err) = result else { return Ok(()) };
        let established = ready.load(Ordering::Acquire);
        if !retryable(&err) || (!established && !reconnecting) || state.options.probe > 0 {
            return Err(err);
        }
        if established {
            retry = Some(Instant::now());
            attempt = 0;
            eprintln!("reconnect begin reason={err}");
            let _ = ui.send(Update::Recovering(true));
        }
    }
}
fn retryable(err: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    err.downcast_ref::<std::io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            BrokenPipe | UnexpectedEof | TimedOut | ConnectionReset | ConnectionAborted
        )
    })
}
// Keep the reference chain through a short arrival burst. Losing even one
// compressed frame otherwise discards every prediction until the next IDR.
// Never block the receive/watchdog thread on a frozen decoder.
#[cfg(any(target_os = "macos", all(test, not(target_os = "android"))))]
fn enqueue_burst(
    tx: &SyncSender<Frame>,
    mut frame: Frame,
) -> Result<(), mpsc::TrySendError<Frame>> {
    loop {
        match tx.try_send(frame) {
            Err(mpsc::TrySendError::Full(f)) if f.arrived.elapsed() < Duration::from_millis(18) => {
                frame = f;
                thread::sleep(Duration::from_micros(350));
            }
            result => return result,
        }
    }
}
fn receive(
    rx: Receiver<Incoming>,
    frames: FrameSender,
    ui: Sender<Update>,
    out: &Output,
    ready: &AtomicBool,
    reconnecting: bool,
) -> Result<()> {
    let mut traffic = crate::traffic::Traffic::new("media_rx_mbps");
    let mut pending = VecDeque::<Assembly>::new();
    let mut early = Vec::<(u32, u16, Vec<u8>)>::new();
    let mut latest = 0;
    let mut needs_key = true;
    let mut retry_key = Instant::now();
    let mut pulse = Instant::now();
    let mut last = Instant::now();
    loop {
        let timeout = if pending.is_empty() {
            Duration::from_millis(500)
        } else {
            Duration::from_millis(1)
        };
        let msg = rx.recv_timeout(timeout);
        match msg {
            Ok(Incoming::ReadError(e)) => return Err(e.context("连接已关闭")),
            Ok(Incoming::End) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(
                    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "连接已关闭").into(),
                )
            }
            Ok(Incoming::Message(CONTROL, data)) => match serde_json::from_slice(&data)? {
                Cmd::Mode(c, b, u) => {
                    let _ = ui.send(Update::Mode(c, b, u));
                }
                Cmd::Error(s) => bail!("{s}"),
                #[cfg(any(
                    windows,
                    target_os = "macos",
                    all(target_os = "linux", feature = "linux-gui")
                ))]
                Cmd::Drag(token, names)
                    if (1..=256).contains(&names.len())
                        && names
                            .iter()
                            .all(|n| valid(n.strip_suffix('/').unwrap_or(n))) =>
                {
                    let _ = ui.send(Update::Drag(token, names));
                }
                Cmd::Status(s) => {
                    let _ = ui.send(Update::Info(s));
                }
                _ => (),
            },
            Ok(Incoming::Message(AUDIO, data)) => {
                let _ = ui.send(Update::Sound(data));
            }
            Ok(Incoming::Message(k @ (CLIP | MANUAL), data)) => {
                if (k == CLIP && data.len() >= 4 && (data.len() == 4 || valid_clip(&data[4..])))
                    || (k == MANUAL && valid_clip(&data))
                {
                    let _ = ui.send(Update::Clipboard(k == CLIP, data));
                }
            }
            Ok(Incoming::Message(k @ (ANNOUNCE | VIDEO), mut data)) => {
                traffic.add(data.len() + 5);
                let m = Meta::parse(&data)?;
                ensure!(m.id == latest + 1, "帧号错误");
                latest = m.id;
                let mut a = if k == VIDEO {
                    ensure!(data.len() == m.size + 14, "视频尺寸错误");
                    data.drain(..14);
                    Assembly::complete(m, data)
                } else {
                    ensure!(m.size <= 512 * 1024, "UDP 帧过大");
                    Assembly::new(m)
                };
                early.retain(|(id, i, b)| {
                    if *id == m.id {
                        a.add(*i, b)
                    }
                    *id > m.id
                });
                pending.push_back(a);
            }
            Ok(Incoming::Message(REPAIR, b)) if b.len() >= 6 => {
                traffic.add(b.len() + 5);
                if let Some(a) = pending.iter_mut().find(|v| v.frame.m.id == be32(&b)) {
                    a.add(be16(&b[4..]), &b[6..])
                }
            }
            Ok(Incoming::Part(id, i, b)) => {
                traffic.add(b.len() + crate::wire::DATAGRAM_OVERHEAD);
                if id > latest {
                    if early.len() < 1200 {
                        early.push((id, i, b))
                    }
                } else if let Some(a) = pending.iter_mut().find(|v| v.frame.m.id == id) {
                    a.add(i, &b)
                }
            }
            _ => (),
        }
        while let Some(a) = pending.front_mut() {
            if !a.done() {
                let elapsed = a.frame.arrived.elapsed();
                if elapsed > Duration::from_millis(35) {
                    pending.pop_front();
                    needs_key = true;
                    control(out, &Cmd::Loss)?;
                    retry_key = Instant::now();
                    continue;
                }
                if !a.asked && elapsed >= Duration::from_millis(3) {
                    a.asked = true;
                    control(out, &Cmd::Missing(a.frame.m.id, a.missing()))?
                }
                break;
            }
            let mut f = pending.pop_front().unwrap().frame;
            let now = Instant::now();
            // Android 只有交给解码端的帧才能续期。持续收到缺少参考帧的 P 帧也必须超时重连。
            if !cfg!(target_os = "android") {
                last = now;
            }
            if now.duration_since(pulse) >= Duration::from_millis(500) {
                pulse = now;
                let _ = ui.send(Update::VideoActivity(f.m.id, now));
            }
            control(out, &Cmd::Ack(f.m.id))?;
            if needs_key && !f.m.key {
                // A dropped or throttled refresh must not leave the client
                // acknowledging predicted frames forever with an empty display.
                // Android 在解码背压期间可能错过被限流的刷新，略晚于主机 180ms 窗口重试。
                let retry_ms = if cfg!(target_os = "android") {
                    210
                } else {
                    750
                };
                if retry_key.elapsed() >= Duration::from_millis(retry_ms) {
                    eprintln!("video_key_retry id={}", f.m.id);
                    control(out, &Cmd::Refresh)?;
                    retry_key = Instant::now();
                }
                continue;
            }
            f.arrived = now;
            #[cfg(target_os = "macos")]
            let sent = enqueue_burst(&frames, f);
            #[cfg(not(target_os = "macos"))]
            let sent = frames.try_send(f);
            match sent {
                Ok(()) => {
                    last = now;
                    if needs_key && !ready.swap(true, Ordering::AcqRel) && reconnecting {
                        eprintln!("reconnect ready frame={latest}");
                        let _ = ui.send(Update::Recovering(false));
                    }
                    needs_key = false;
                }
                Err(mpsc::TrySendError::Full(_)) => {
                    needs_key = true;
                    retry_key = Instant::now();
                    control(out, &Cmd::Refresh)?
                }
                Err(_) => return Ok(()),
            }
        }
        if last.elapsed() >= Duration::from_secs(12) {
            eprintln!(
                "video_timeout last_id={latest} pending={} early={} idle_ms={}",
                pending.len(),
                early.len(),
                last.elapsed().as_millis()
            );
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "超过 12 秒无有效视频帧",
            )
            .into());
        }
    }
}
fn probe(o: Options) -> Result<()> {
    let count = o.probe;
    let client = Client::open(o);
    let mut parser = Parser::default();
    let mut udp = false;
    let mut udp_frames = 0;
    let mut prev_decoded = None;
    let mut prev_arrived = None;
    let mut stages = Vec::with_capacity(count.min(4096) as usize);
    let mut gaps = Vec::<u64>::new();
    let mut skipped = 0;
    let mut last_id = 0;
    let mut first = None;
    let mut shifts = 0;
    #[cfg(target_os = "macos")]
    let mut decoder = crate::mac::Decoder::default();
    for i in 0..count {
        let f = match client.frames.recv_timeout(Duration::from_secs(16)) {
            Ok(f) => f,
            Err(e) => {
                // 帧通道可能先于 Closed 被释放。保留连接失败原因，避免只显示通道关闭。
                let deadline = Instant::now() + Duration::from_millis(500);
                while let Ok(u) = client
                    .updates
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    if let Update::Closed(reason) = u {
                        if !reason.is_empty() {
                            bail!("{reason}")
                        }
                        break;
                    }
                }
                return Err(e.into());
            }
        };
        let dequeued = Instant::now();
        let (data, rows) = parser.parse(&f)?;
        ensure!(!data.is_empty(), "no picture");
        shifts += rows.is_some() as usize;
        #[cfg(target_os = "macos")]
        crate::mac::probe_frame(&mut decoder, &parser, &data, rows, &f)?;
        let decoded = Instant::now();
        if let Some(last) = prev_decoded {
            gaps.push(decoded.duration_since(last).as_micros() as u64);
            skipped += f.m.id.saturating_sub(last_id + 1);
        }
        if let Some(at) = prev_arrived {
            stages.push((
                f.m.id,
                f.arrived.saturating_duration_since(at).as_micros(),
                dequeued.saturating_duration_since(f.arrived).as_micros(),
                decoded.duration_since(dequeued).as_micros(),
                f.m.size,
                f.m.id.saturating_sub(last_id + 1),
            ));
        }
        prev_arrived = Some(f.arrived);
        prev_decoded = Some(decoded);
        last_id = f.m.id;
        if i == 0 {
            println!("first={}x{} hevc={}", f.m.w, f.m.h, f.m.hevc);
            first = Some(Instant::now())
        }
        while let Ok(u) = client.updates.try_recv() {
            if let Update::Mode(c, r, v) = u {
                println!("mode={c} budget={r} udp={v}");
                udp = v
            }
        }
        if udp {
            udp_frames += 1
        }
    }
    println!(
        "frames={count} fps={:.2} udp_frames={udp_frames} scroll={shifts}",
        (count - 1) as f64 / first.unwrap().elapsed().as_secs_f64()
    );
    if !stages.is_empty() {
        for (name, k) in [("rx", 0), ("queue", 1), ("parse_vt", 2)] {
            stages.sort_unstable_by_key(|s| [s.1, s.2, s.3][k]);
            let q = |i: usize| {
                let s = stages[i];
                [s.1, s.2, s.3][k]
            };
            let (id, rx, queue, vt, bytes, lost) = stages[stages.len() - 1];
            println!("stage={name} p99_us={} max_us={} id={id} rx_us={rx} queue_us={queue} vt_us={vt} bytes={bytes} skipped={lost}", q(stages.len()*99/100), q(stages.len()-1));
        }
    }
    if !gaps.is_empty() {
        gaps.sort_unstable();
        println!(
            "decode_gap_us p50={} p95={} p99={} max={} missing={skipped}",
            gaps[gaps.len() / 2],
            gaps[gaps.len() * 95 / 100],
            gaps[gaps.len() * 99 / 100],
            gaps.last().unwrap()
        );
    }
    client.send(Cmd::Quit);
    let _ = client.updates.recv_timeout(Duration::from_millis(300));
    Ok(())
}
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn start_sharing() -> Result<Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .arg("--pair-ui")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        use std::io::BufRead;
        let mut line = String::new();
        let _ = std::io::BufReader::new(&mut pipe).read_line(&mut line);
        let _ = tx.send(line);
    });
    let ready = rx.recv_timeout(Duration::from_secs(8)).unwrap_or_default();
    if ready != "READY\n" {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(reason) = ready.strip_prefix("ERROR ") {
            bail!("{}", reason.trim())
        }
        bail!("启动共享失败，请检查系统密钥库、端口 49215、已有共享和包内 FFmpeg");
    }
    Ok(child)
}

pub fn entry() -> i32 {
    let result = (|| -> Result<()> {
        #[cfg(not(target_os = "android"))]
        match std::env::args().nth(1).as_deref() {
            #[cfg(windows)]
            Some("--windows-service") => return crate::service::run(),
            #[cfg(windows)]
            Some("--desktop-session" | "--console-session") => return crate::service::session(),
            #[cfg(all(windows, not(test)))]
            Some("--service-approve" | "--service-import") => return crate::direct::approve_service(),
            #[cfg(all(windows, not(test)))]
            Some("--service-password") => return crate::direct::sync_service_password(),
            #[cfg(target_os = "macos")]
            Some("--capture-vt") => return crate::portable::video::capture_entry(),
            #[cfg(native_amf)]
            Some("--capture-amf" | "--capture-cpu") => return crate::portable::video::amf_entry(),
            Some("--set-password") => {
                use std::io::{BufRead, IsTerminal};
                ensure!(
                    !std::io::stdin().is_terminal(),
                    "请通过标准输入管道提供共享密码，或在共享本机中设置"
                );
                let mut password = String::new();
                std::io::stdin().lock().take(260).read_line(&mut password)?;
                while password.ends_with(['\r', '\n']) {
                    password.pop();
                }
                return direct::password::host::configure(password);
            }
            Some("--server" | "--pair-ui") => {
                let port = std::env::args()
                    .nth(2)
                    .map(|v| v.parse::<u16>())
                    .transpose()?
                    .unwrap_or(direct::PORT);
                ensure!(port > 0, "端口无效");
                #[cfg(target_os = "linux")]
                return direct::serve(port);
                #[cfg(any(windows, target_os = "macos"))]
                return crate::portable::serve(port);
            }
            Some(cmd @ ("--devices" | "--allow" | "--revoke")) => {
                return direct::access::manage(cmd, &std::env::args().skip(2).collect::<Vec<_>>())
            }
            Some("--forget-devices") => return direct::forget(),
            _ => (),
        }
        #[cfg(any(windows, target_os = "macos"))]
        match std::env::args().nth(1).as_deref() {
            Some("--bridge") => return crate::portable::bridge(false),
            Some("--bridge-files") => return crate::portable::bridge(true),
            _ => (),
        }
        let o = Options::parse()?;
        if o.probe > 0 {
            return probe(o);
        }
        #[cfg(target_os = "macos")]
        {
            crate::mac::run(o)
        }
        #[cfg(windows)]
        {
            crate::windows::run(o).inspect_err(crate::windows::show_error)
        }
        #[cfg(all(target_os = "linux", feature = "linux-gui"))]
        {
            crate::linux::run(o)
        }
        #[cfg(not(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", feature = "linux-gui")
        )))]
        bail!("当前构建仅含收流探测，请执行 make linux-client 构建 Linux 图形客户端")
    })();
    if let Err(e) = result {
        if std::env::args().nth(1).as_deref() == Some("--pair-ui") {
            let _ = writeln!(std::io::stdout(), "ERROR {e}");
        }
        eprintln!("DeskLink: {e:#}");
        1
    } else {
        0
    }
}
#[test]
fn addresses() {
    assert_eq!(
        hosts("box,[2001:db8::1],box,192.0.2.1").unwrap(),
        ["box", "2001:db8::1", "192.0.2.1"]
    );
    assert_eq!(
        hosts("host:49215,host:8080,[fd11::7]:1234,fd11::7").unwrap(),
        ["host:49215", "host:8080", "[fd11::7]:1234", "fd11::7"]
    );
    for s in [
        "host:0",
        "host:65536",
        "[fd11::5]:",
        "host:abc",
        "-v",
        "a b",
        "1.2.3.456",
        "x;pwd",
        "",
        "@box",
        "user@",
        "a@b@c",
        "-v@box",
        "user@-o",
        "a b@box",
        "user@x;pwd",
        "user@[::1]extra",
    ] {
        assert!(hosts(s).is_err())
    }
}
#[test]
fn ssh_destinations() {
    let targets = hosts("lab, alice@[2001:db8::1], alice@2001:db8::1\nbob@lab # backup").unwrap();
    assert_eq!(targets, ["lab", "alice@2001:db8::1", "bob@lab"]);
    for (destination, address) in targets.iter().zip(["lab", "2001:db8::1", "lab"]) {
        let command = ssh(destination);
        assert_eq!(
            command
                .get_args()
                .skip_while(|s| *s != "--")
                .nth(1)
                .unwrap(),
            destination.as_str()
        );
        assert_eq!(udp_host(destination), address);
    }
    for h in ["mac://alice@host", "win://alice@host"] {
        assert_eq!(hosts(h).unwrap(), [h]);
        assert_eq!(udp_host(h), "host");
        assert!(ssh(h).get_args().any(|v| v == "alice@host"));
    }
    for (value, endpoint, port) in [
        ("ssh://Office", "Office", None),
        ("alice@Office:2222", "alice@Office", Some("2222")),
        ("ssh://[fd11::7]:49215", "fd11::7", Some("49215")),
        ("mac://user@[fd11::7]:22", "user@fd11::7", Some("22")),
        ("win://user@pc:2222", "user@pc", Some("2222")),
    ] {
        assert_eq!(hosts(value).unwrap(), [value]);
        assert!(!bare_address(value));
        let cmd = ssh(value);
        let args = cmd
            .get_args()
            .map(|a| a.to_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(args.windows(2).find(|a| a[0] == "--").unwrap()[1], endpoint);
        assert_eq!(args.windows(2).find(|a| a[0] == "-p").map(|a| a[1]), port);
    }
    for bad in [
        "ssh://",
        "ssh://-o",
        "ssh://alice@pc:0",
        "user@box:65536",
        "ssh://user:pass@box",
        "win://",
        "mac://-o",
        "win://a@b & whoami",
        "mac://foo/bar",
        "http://foo",
        "mac://win://a",
    ] {
        assert!(hosts(bad).is_err());
    }
    assert!(hosts(include_str!("macos/desklink-hosts.txt")).is_err());
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    struct Tap(Sender<Vec<u8>>, Vec<u8>);
    impl Write for Tap {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.1.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            let _ = self.0.send(std::mem::take(&mut self.1));
            Ok(())
        }
    }
    #[test]
    fn offline_only_keeps_settings_and_quit() {
        let (tx, actions) = mpsc::channel();
        let mut c = Controls {
            actions,
            options: Options {
                addr: "lab".into(),
                mode: "landscape".into(),
                codec: "fast".into(),
                limit: 75,
                dynamic: true,
                tcp: false,
                sync: true,
                direct: true,
                probe: 0,
                high_refresh: false,
                scroll: true,
            },
            audio: false,
            quit: false,
        };
        for cmd in [
            Cmd::Key(37, true),
            Cmd::Mouse(1, 2, 1, true),
            Cmd::Copy(true),
        ] {
            assert!(!c.remember(&Action::Cmd(cmd)));
        }
        tx.send(Action::Data(PASTE, b"Told".to_vec())).unwrap();
        tx.send(Action::Files(None)).unwrap();
        for cmd in [
            Cmd::Rotate("portrait".into()),
            Cmd::Rate(35),
            Cmd::Codec("hevc".into()),
            Cmd::Auto(false),
            Cmd::Audio(true),
            Cmd::Sync(false),
        ] {
            tx.send(Action::Cmd(cmd)).unwrap();
        }
        c.offline(Duration::ZERO);
        assert!(!c.quit && c.actions.try_recv().is_err());
        let (t, requests) = mpsc::channel();
        c.start(&output(Tap(t, vec![]))).unwrap();
        let sent: Vec<Cmd> = requests
            .try_iter()
            .map(|b| {
                let (k, j) = read(&mut &b[..]).unwrap();
                assert_eq!(k, CONTROL);
                serde_json::from_slice(&j).unwrap()
            })
            .collect();
        assert!(
            matches!(&sent[..], [Cmd::Start {mode,codec,limit:35,dynamic:false,..},Cmd::Auto(false),Cmd::Audio(true)] if mode=="portrait" && codec=="hevc")
        );
        tx.send(Action::Cmd(Cmd::Quit)).unwrap();
        c.offline(Duration::ZERO);
        assert!(c.quit);
    }
    #[cfg(not(target_os = "android"))]
    #[test]
    fn automatic_ssh_only_for_unqualified_names() {
        if std::env::var_os("DESKLINK_SSH").is_some() {
            return;
        }
        for name in ["Office", "192.0.2.10", "fd11::10", "[fd11::10]"] {
            let h = hosts(name).unwrap().remove(0);
            assert_eq!(Route::initial(&h), Route::AutoSsh);
            let cmd = ssh_session(&h, false);
            let args = cmd.get_args().collect::<Vec<_>>();
            for option in [
                "BatchMode=yes",
                "StrictHostKeyChecking=yes",
                "PreferredAuthentications=publickey",
                "ClearAllForwardings=yes",
                "ConnectTimeout=2",
            ] {
                assert!(args.iter().any(|a| *a == option));
            }
            assert_eq!(*args.last().unwrap(), "exec");
            assert_eq!(args[args.len() - 2], name.trim_matches(['[', ']']));
        }
        for name in ["Office:49215", "[fd11::10]:49215", "host:5555"] {
            assert_eq!(Route::initial(&hosts(name).unwrap()[0]), Route::Direct);
        }
        for name in [
            "ssh://Office",
            "alice@Office",
            "mac://Office",
            "win://Office",
        ] {
            assert_eq!(Route::initial(name), Route::Ssh);
            assert!(!ssh_session(name, false)
                .get_args()
                .any(|a| a == "BatchMode=yes"));
        }
    }
    #[test]
    fn retry_only_on_transport_failure() {
        use std::io::ErrorKind;
        for kind in [
            ErrorKind::TimedOut,
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
        ] {
            assert!(retryable(
                &anyhow::Error::new(std::io::Error::from(kind)).context("closed")
            ));
        }
        assert!(!retryable(&anyhow::anyhow!(
            "此会话已结束，桌面可能已被其他客户端接管"
        )));
        assert!(!retryable(&anyhow::anyhow!("帧号错误")));
        assert!(ssh_session("lab", true)
            .get_args()
            .any(|s| s == "BatchMode=yes"));
    }
    #[test]
    fn recover_missing_and_resume() {
        let (tx, rx) = mpsc::sync_channel(32);
        let (ft, fr) = mpsc::sync_channel(3);
        let (ui, _) = mpsc::channel();
        let (t, requests) = mpsc::channel();
        let reader = thread::spawn(move || {
            let out: Output = Arc::new(Mutex::new(Box::new(Tap(t, vec![]))));
            let _ = receive(rx, ft, ui, &out, &AtomicBool::new(false), false);
        });
        let next = || {
            let b = requests.recv_timeout(Duration::from_secs(1)).unwrap();
            let (k, j) = read(&mut &b[..]).unwrap();
            assert_eq!(k, CONTROL);
            serde_json::from_slice::<Cmd>(&j).unwrap()
        };
        let mut m = Meta {
            high_refresh: false,
            id: 1,
            size: CHUNK + 1,
            w: 3840,
            h: 2160,
            key: true,
            hevc: true,
            rate: 75,
        };
        tx.send(Incoming::Part(1, 1, vec![42])).unwrap();
        tx.send(Incoming::Message(ANNOUNCE, m.pack().to_vec()))
            .unwrap();
        assert_eq!(next(), Cmd::Missing(1, vec![0]));
        let mut fix = vec![0, 0, 0, 1, 0, 0];
        fix.resize(CHUNK + 6, 0);
        tx.send(Incoming::Message(REPAIR, fix)).unwrap();
        assert_eq!(next(), Cmd::Ack(1));
        assert_eq!(fr.recv().unwrap().data[CHUNK], 42);
        m.id = 2;
        m.key = false;
        tx.send(Incoming::Message(ANNOUNCE, m.pack().to_vec()))
            .unwrap();
        assert_eq!(next(), Cmd::Missing(2, vec![0, 1]));
        assert_eq!(next(), Cmd::Loss);
        // The initial key request is lost. Predicted frames are still ACKed,
        // so relying on the overall 12-second network timeout would hang.
        thread::sleep(Duration::from_millis(800));
        for id in [3, 4] {
            m.id = id;
            m.key = id == 4;
            m.size = 1;
            let mut b = m.pack().to_vec();
            b.push(0);
            tx.send(Incoming::Message(VIDEO, b)).unwrap();
            assert_eq!(next(), Cmd::Ack(id));
            if id == 3 {
                assert_eq!(next(), Cmd::Refresh);
                assert!(fr.try_recv().is_err());
            }
        }
        assert_eq!(fr.recv().unwrap().m.id, 4);
        tx.send(Incoming::End).unwrap();
        reader.join().unwrap()
    }
}

#[cfg(all(test, not(target_os = "android")))]
#[test]
fn decoder_burst_keeps_prediction_and_bounds_stalled_wait() {
    let (tx, rx) = mpsc::sync_channel(1);
    let frame = |id| Frame {
        m: Meta {
            id,
            size: 1,
            w: 2,
            h: 2,
            key: id == 1,
            hevc: true,
            rate: 75,
            high_refresh: false,
        },
        data: vec![0],
        arrived: Instant::now(),
    };
    assert!(tx.try_send(frame(1)).is_ok());
    let drain = thread::spawn(move || {
        thread::sleep(Duration::from_millis(3));
        assert_eq!(rx.recv().unwrap().m.id, 1);
        rx
    });
    assert!(enqueue_burst(&tx, frame(2)).is_ok());
    let rx = drain.join().unwrap();
    assert!(matches!(
        enqueue_burst(&tx, frame(3)),
        Err(mpsc::TrySendError::Full(_))
    ));
    assert_eq!(rx.recv().unwrap().m.id, 2);
}

// Owned by the home window. Never leave an unattended listener behind on exit.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) struct Sharing(pub Child);
#[cfg(any(windows, target_os = "macos"))]
impl Drop for Sharing {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn open_remote(addr: &str, sync: bool) -> Result<()> {
    hosts(addr)?;
    Command::new(std::env::current_exe()?)
        .arg("--host")
        .arg(addr)
        .env("DESKLINK_CLIPBOARD", if sync { "1" } else { "0" })
        .spawn()
        .context("启动远程窗口失败")?;
    Ok(())
}
