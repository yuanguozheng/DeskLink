//! 直连只传桌面和文件协议。使用 Noise XX 双向认证，未授权时绝不启动桌面进程。
use crate::wire::random;
#[cfg(all(test, any(win_view_bench, target_os = "macos")))]
#[path = "../scripts/bench/windows/view_lan.rs"]
pub(crate) mod view_lan;
#[path = "password.rs"]
pub(crate) mod password;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[cfg(not(target_os = "android"))]
#[path = "access.rs"]
pub(crate) mod access;
#[cfg(target_os = "macos")]
pub(crate) fn allows_media(ip: std::net::IpAddr) -> bool {
    access::Networks::configured().is_ok_and(|nets| nets.allows(ip))
}
#[path = "vault.rs"]
pub(crate) mod vault;
pub const PORT: u16 = 49215;
const HELLO: &[u8] = b"DeskLink/3";
type Key = [u8; 32];

pub fn target(host: &str) -> Result<(String, u16)> {
    let (name, port) = if let Some(rest) = host.strip_prefix('[') {
        let (ip, tail) = rest.split_once(']').context("IPv6 地址缺少 ]")?;
        ensure!(ip.contains(':'), "无效 IPv6 地址");
        (
            ip,
            if tail.is_empty() {
                PORT
            } else {
                tail.strip_prefix(':').context("无效端口")?.parse()?
            },
        )
    } else if host.matches(':').count() == 1 {
        let (name, p) = host.split_once(':').unwrap();
        (name, p.parse()?)
    } else {
        (host, PORT)
    };
    ensure!(port > 0 && !name.is_empty(), "无效地址或端口");
    Ok((name.to_ascii_lowercase(), port))
}

#[derive(Serialize, Deserialize)]
struct Devices {
    #[serde(default)]
    password: Option<password::Record>,
    secret: Key,
    hosts: BTreeMap<String, Key>,
    clients: BTreeSet<Key>,
    #[serde(default)]
    policies: BTreeMap<String, String>,
    #[serde(default)]
    last: Option<String>,
}
static LOCK: Mutex<()> = Mutex::new(());
// 多窗口和管理命令跨进程串行读改写，避免旧会话覆盖撤销结果。
fn transaction(path: &Path) -> Result<(std::sync::MutexGuard<'static, ()>, fs::File)> {
    let lock = LOCK.lock().unwrap();
    let mut opts = fs::OpenOptions::new();
    opts.create(true).write(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    let file = opts.open(path.with_extension("lock"))?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok((lock, file))
}
#[cfg(target_os = "android")]
pub static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn path() -> Result<PathBuf> {
    #[cfg(windows)]
    if crate::service::active() {
        let p = crate::service::root()?.join("state").join("devices.vault");
        ensure!(p.is_file(), "尚未配置服务授权");
        return Ok(p);
    }
    #[cfg(target_os = "android")]
    let dir = ROOT.get().context("设备目录不可用")?.clone();
    #[cfg(not(target_os = "android"))]
    let dir = PathBuf::from(
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .context("用户目录不可用")?,
    )
    .join(".desklink");
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
    }
    #[cfg(windows)]
    fs::create_dir_all(&dir)?;
    #[cfg(all(unix, not(target_os = "android")))]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "~/.desklink 必须是本用户的私有目录，权限应为 700"
        );
    }
    Ok(dir.join("devices.vault"))
}
impl Devices {
    fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(b) => vault::decode(&b),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // 仅当新库尚未创建时迁移同一用户的旧身份，不会将密文解密错误当作新安装。
                let legacy = path.with_file_name("devices.json");
                if legacy.is_file() {
                    let d: Self = serde_json::from_slice(&fs::read(&legacy)?)?;
                    d.save(path, true)?;
                    fs::remove_file(legacy)?;
                    return Ok(d);
                }
                let d = Self {
                    password: None,
                    secret: random()?,
                    hosts: Default::default(),
                    last: None,
                    clients: Default::default(),
                    policies: Default::default(),
                };
                d.save(path, true)?;
                Ok(d)
            }
            Err(e) => Err(e.into()),
        }
    }
    fn save(&self, path: &Path, new: bool) -> Result<()> {
        let tmp = path.with_extension(format!("{:016x}.tmp", u64::from_be_bytes(random()?)));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let encrypted = vault::encode(self)?;
        let mut f = options.open(&tmp)?;
        f.write_all(&encrypted)?;
        f.sync_all()?;
        drop(f);
        // Android 沙箱拒绝 hard link，应用单进程内由 LOCK 串行创建并原子替换。
        if new && !cfg!(target_os = "android") {
            let result = fs::hard_link(&tmp, path);
            let _ = fs::remove_file(&tmp);
            result?;
        } else {
            fs::rename(tmp, path)?;
        }
        Ok(())
    }
}
#[cfg(not(target_os = "android"))]
pub fn forget() -> Result<()> {
    let p = path()?;
    let _lock = transaction(&p)?;
    let mut d = Devices::load(&p)?;
    d.clients.clear();
    d.policies.clear();
    d.hosts.clear();
    d.last = None;
    d.save(&p, false)
}

// 只从已认证的主机中预填地址，启动不会自动发起连接。
#[cfg(not(target_os = "android"))]
pub fn recent() -> Option<String> {
    let d = vault::decode(&fs::read(path().ok()?).ok()?).ok()?;
    recent_address(d)
}
#[cfg(not(target_os = "android"))]
fn recent_address(d: Devices) -> Option<String> {
    let id = d.last?;
    d.hosts.get(&id)?;
    let (name, port) = id.strip_prefix('[')?.split_once("]:")?;
    let port = port.parse::<u16>().ok()?;
    Some(if port == PORT {
        name.to_owned()
    } else if name.contains(':') {
        id
    } else {
        format!("{name}:{port}")
    })
}

// 只在处理一条记录时共享 Noise 状态，阻塞读写不会持锁。
type State = Arc<Mutex<snow::TransportState>>;
struct Reader {
    tcp: TcpStream,
    state: State,
    encrypted: Vec<u8>,
    plain: Vec<u8>,
    offset: usize,
    len: usize,
}
struct Writer {
    tcp: TcpStream,
    state: State,
    buf: Vec<u8>,
}
pub struct Guard(pub(crate) TcpStream);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}
fn invalid(e: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e)
}
impl Read for Reader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.offset == self.len {
            let mut h = [0; 2];
            self.tcp.read_exact(&mut h)?;
            let n = u16::from_be_bytes(h) as usize;
            self.tcp.read_exact(&mut self.encrypted[..n])?;
            self.len = self
                .state
                .lock()
                .unwrap()
                .read_message(&self.encrypted[..n], &mut self.plain)
                .map_err(invalid)?;
            self.offset = 0;
            if self.len == 0 {
                return Err(io::Error::from(io::ErrorKind::InvalidData));
            }
        }
        let n = out.len().min(self.len - self.offset);
        out[..n].copy_from_slice(&self.plain[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}
impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let size = data.len().min(65535 - 16);
        let n = self
            .state
            .lock()
            .unwrap()
            .write_message(&data[..size], &mut self.buf[2..])
            .map_err(invalid)?;
        self.buf[..2].copy_from_slice(&(n as u16).to_be_bytes());
        self.tcp.write_all(&self.buf[..2 + n])?;
        Ok(size)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct Session {
    guard: Guard,
    r: Reader,
    w: Writer,
    peer: Key,
    binding: Vec<u8>,
    local: Key,
}
fn handshake(mut tcp: TcpStream, initiator: bool, secret: &Key) -> Result<Session> {
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_secs(6)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(8)))?;
    let b = snow::Builder::new("Noise_XX_25519_AESGCM_SHA256".parse()?)
        .prologue(HELLO)?
        .local_private_key(secret)?;
    let mut hs = if initiator {
        b.build_initiator()?
    } else {
        b.build_responder()?
    };
    let mut buf = [0; 256];
    while !hs.is_handshake_finished() {
        if hs.is_my_turn() {
            let n = hs.write_message(&[], &mut buf)?;
            tcp.write_all(&(n as u16).to_be_bytes())?;
            tcp.write_all(&buf[..n])?;
        } else {
            let mut h = [0; 2];
            tcp.read_exact(&mut h)?;
            let n = u16::from_be_bytes(h) as usize;
            ensure!(n <= buf.len(), "对端不是 DeskLink 直连服务");
            tcp.read_exact(&mut buf[..n])?;
            hs.read_message(&buf[..n], &mut [0; 256])?;
        }
    }
    let binding = hs.get_handshake_hash().to_vec();
    let peer = hs.get_remote_static().context("缺少设备身份")?.try_into()?;
    let state = Arc::new(Mutex::new(hs.into_transport_mode()?));
    tcp.set_read_timeout(Some(Duration::from_secs(65)))?;
    Ok(Session {
        guard: Guard(tcp.try_clone()?),
        r: Reader {
            tcp: tcp.try_clone()?,
            state: state.clone(),
            encrypted: vec![0; 65535],
            plain: vec![0; 65535],
            len: 0,
            offset: 0,
        },
        w: Writer {
            tcp,
            state,
            buf: vec![0; 65537],
        },
        peer,
        binding,
        local: *secret,
    })
}
impl Session {
    fn trust_host(&self, path: &Path, addr: &str, add: bool) -> Result<bool> {
        let _lock = transaction(path)?;
        let mut d = Devices::load(path)?;
        ensure!(d.secret == self.local, "设备身份已变化");
        if let Some(old) = d.hosts.get(addr) {
            ensure!(*old == self.peer, "主机身份已改变，已拒绝连接");
            if !add || d.last.as_deref() == Some(addr) {
                return Ok(true);
            }
        }
        // 新地址必须由已经认证的主机密钥证明身份。已有地址的密钥不一致仍直接拒绝。
        if !add {
            return Ok(d.hosts.values().any(|key| *key == self.peer));
        }
        d.last = Some(addr.to_owned());
        d.hosts.insert(addr.to_owned(), self.peer);
        d.save(path, false)?;
        Ok(true)
    }
}
pub type Input = Box<dyn Read + Send>;
pub type Sink = Box<dyn Write + Send>;
pub type Pipe = (Guard, Input, Sink, u8);
fn identity(path: &Path) -> Result<Key> {
    let _lock = transaction(path)?;
    Ok(Devices::load(path)?.secret)
}
fn connect_desktop(addr: std::net::SocketAddr) -> io::Result<TcpStream> {
    #[cfg(target_os = "macos")]
    {
        use std::{net::IpAddr, os::fd::FromRawFd};
        extern "C" {
            fn dl_wired_connect(family: i32, ip: *const u8, port: u16) -> i32;
        }
        // The native helper borrows the address only for this call and
        // transfers ownership of a connected, blocking socket on success.
        let fd = match addr.ip() {
            IpAddr::V4(ip) if ip.is_private() => unsafe {
                dl_wired_connect(libc::AF_INET, ip.octets().as_ptr(), addr.port())
            },
            IpAddr::V6(ip) if ip.octets()[0] & 0xfe == 0xfc => unsafe {
                dl_wired_connect(libc::AF_INET6, ip.octets().as_ptr(), addr.port())
            },
            _ => -1,
        };
        if fd >= 0 {
            return Ok(unsafe { TcpStream::from_raw_fd(fd) });
        }
    }
    TcpStream::connect_timeout(&addr, Duration::from_secs(4))
}

#[cfg(target_os = "macos")]
pub(crate) fn interface(socket: &TcpStream) -> Option<(std::net::IpAddr, u32)> {
    use std::os::fd::AsRawFd;
    let ip = socket.peer_addr().ok()?.ip();
    let (level, opt) = if ip.is_ipv6() {
        (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
    } else {
        (libc::IPPROTO_IP, libc::IP_BOUND_IF)
    };
    let mut index = 0u32;
    let mut len = std::mem::size_of_val(&index) as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            level,
            opt,
            (&mut index as *mut u32).cast(),
            &mut len,
        )
    };
    (rc == 0 && index != 0).then_some((ip, index))
}

pub fn dial(
    host: &str,
    ticket: &str,
    files: bool,
    ask: impl FnOnce() -> Option<String>,
) -> Result<Pipe> {
    // 系统可能要求首次解锁钥匙串，不能让远端在此期间等待握手。
    let p = path()?;
    let key = identity(&p)?;
    let (name, port) = target(host)?;
    let id = format!("[{name}]:{port}");
    let mut why = "没有可用地址";
    let tcp = (name.as_str(), port)
        .to_socket_addrs()
        .with_context(|| format!("直连失败 · 无法解析 {host}"))?
        .take(6)
        .find_map(|a| match connect_desktop(a) {
            Ok(t) => Some(t),
            Err(e) => {
                why = match e.kind() {
                    io::ErrorKind::ConnectionRefused => {
                        "此地址的端口拒绝连接，请检查主机监听地址和端口，无需重新授权"
                    }
                    io::ErrorKind::TimedOut => "连接超时，请检查网络、VPN 路由和防火墙",
                    io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable => {
                        "网络不可达，请检查地址及 VPN 路由"
                    }
                    _ => "无法建立 TCP 连接",
                };
                None
            }
        })
        .with_context(|| format!("直连失败 · {host} (TCP {port}) · {why}"))?;
    #[cfg(target_os = "macos")]
    if !files {
        use std::os::fd::AsRawFd;
        extern "C" {
            fn dl_interactive_video(fd: i32) -> i32;
        }
        // 仅借用已连接的描述符。系统拒绝服务类型提示时仍沿用原有连接。
        if unsafe { dl_interactive_video(tcp.as_raw_fd()) } != 0 {
            eprintln!("video network service: {}", io::Error::last_os_error());
        }
    }
    let s = handshake(tcp, true, &key).with_context(|| {
        format!("直连失败 · {host} 握手中断，请核对 DeskLink 版本及主机允许的来源网段")
    })?;
    client(s, &p, &id, ticket, files, ask)
}
fn client(
    mut s: Session,
    p: &Path,
    id: &str,
    ticket: &str,
    files: bool,
    ask: impl FnOnce() -> Option<String>,
) -> Result<Pipe> {
    let known = s.trust_host(p, id, false)?;
    // 版本位与是否已信任主机分开，避免旧配对弹窗被误解为密码验证。
    s.w.write_all(&[2 | (!known) as u8, files as u8])?;
    let mut hello = [0; 2];
    s.r.read_exact(&mut hello)?;
    if files && hello[0] == 0 {
        anyhow::bail!("主机未授权此设备传输文件");
    }
    ensure!(
        hello[0] != 0,
        "主机未开启首次密码配对，请设置共享密码或使用已配对设备"
    );
    ensure!(matches!(hello[0], 1..=3), "主机响应无效");
    if !known || hello[1] != 0 {
        ensure!(!files && hello[1] == 2, "主机不支持密码登录，请升级主机");
        password::login(&mut s, ask().context("已取消密码登录")?)?;
    }
    let mut request = [0; 5];
    request[0] = files as u8;
    request[1..].copy_from_slice(
        &u32::from_str_radix(ticket.strip_prefix("x870.").context("会话无效")?, 16)?.to_be_bytes(),
    );
    s.w.write_all(&request)?;
    let mut ok = [0];
    s.r.read_exact(&mut ok)?;
    ensure!(ok == [1], "主机拒绝连接，请检查共享密码或设备权限");
    if !files {
        s.trust_host(p, id, true)?;
    }
    s.r.tcp.set_read_timeout(if files {
        Some(Duration::from_secs(120))
    } else {
        None
    })?;
    Ok((s.guard, Box::new(s.r), Box::new(s.w), hello[0]))
}

#[cfg(not(target_os = "android"))]
#[path = "listener.rs"]
mod listener;
#[cfg(not(target_os = "android"))]
pub use listener::serve;
#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;
    use std::{net::TcpListener, thread};

    #[test]
    fn recent_requires_paired_address() {
        for (id, expected) in [
            ("[lab]:49215", "lab"),
            ("[192.0.2.1]:50001", "192.0.2.1:50001"),
            ("[fd11::5]:49215", "fd11::5"),
            ("[fd11::5]:50001", "[fd11::5]:50001"),
        ] {
            let mut d = Devices {
                password: None,
                secret: [1; 32],
                hosts: BTreeMap::new(),
                clients: BTreeSet::new(),
                policies: Default::default(),
                last: Some(id.to_owned()),
            };
            d.hosts.insert(id.to_owned(), [2; 32]);
            assert_eq!(recent_address(d).as_deref(), Some(expected));
        }
        let d = Devices {
            password: None,
            secret: [1; 32],
            hosts: BTreeMap::new(),
            clients: BTreeSet::new(),
            policies: Default::default(),
            last: Some("[old]:49215".into()),
        };
        assert!(recent_address(d).is_none());
    }

    #[test]
    fn password_reconnect_transfer_and_refuse_changed_identity() -> Result<()> {
        let dir = std::env::temp_dir().join(format!(
            "desklink-pair-{:016x}",
            u64::from_be_bytes(random()?)
        ));
        fs::create_dir(&dir)?;
        let c = dir.join("client");
        let h = dir.join("host");
        let client_key = identity(&c)?;
        let host_key = identity(&h)?;
        let mut d = Devices::load(&h)?;
        d.password = Some(password::host::register("isolated-test-pass".into())?);
        d.save(&h, false)?;
        for (id, files, pass, success) in [
            ("lab", true, None, false),
            ("lab", false, None, false),
            ("lab", false, Some("wrong-password"), false),
            ("lab", false, Some("isolated-test-pass"), true),
            ("lab", false, None, true),
            ("lab", true, None, true),
            ("vpn", false, None, true),
            ("vpn", true, None, true),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let addr = listener.local_addr()?;
            let server = h.clone();

            let worker = thread::spawn(move || -> Result<()> {
                let mut s = handshake(listener.accept()?.0, false, &host_key)?;
                let (f, t) = listener::authorize(&mut s, &server)?;
                assert_eq!(files, f);
                assert_eq!(t, "x870.01234567");
                let mut data = vec![0; 155000];
                s.r.read_exact(&mut data)?;
                s.w.write_all(&data)?;
                Ok(())
            });
            let s = handshake(TcpStream::connect(addr)?, true, &client_key)?;
            let pipe = client(s, &c, id, "x870.01234567", files, || {
                assert_ne!(id, "vpn");
                pass.map(str::to_owned)
            });
            assert_eq!(Devices::load(&c)?.hosts.contains_key(id), success);
            assert_eq!(pipe.is_ok(), success);
            if let Ok((_g, mut r, mut w, _)) = pipe {
                let data = vec![87; 155000];
                w.write_all(&data)?;
                let mut echo = vec![0; data.len()];
                r.read_exact(&mut echo)?;
                assert_eq!(data, echo);
            }
            assert_eq!(worker.join().unwrap().is_ok(), success);
            assert_eq!(Devices::load(&h)?.clients.len(), usize::from(success));
        }
        let l = TcpListener::bind("127.0.0.1:0")?;
        let addr = l.local_addr()?;
        let worker = thread::spawn(move || {
            handshake(l.accept().unwrap().0, false, &random().unwrap()).unwrap()
        });
        let s = handshake(TcpStream::connect(addr)?, true, &client_key)?;
        let _other = worker.join().unwrap();
        assert!(s.trust_host(&c, "lab", false).is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}

// 系统服务的密码记录只由原安装管理员同步，使用机器 DPAPI 和管理员 ACL 保护。
// 不导入客户端目标与历史，也不读取 Windows 登录密码。
#[cfg(all(windows, not(test)))]
fn service_installation_root() -> Result<PathBuf> {
    use std::os::windows::{ffi::OsStringExt, fs::MetadataExt};
    use windows_sys::Win32::UI::Shell::{IsUserAnAdmin, SHGetFolderPathW, CSIDL_PROGRAM_FILES};
    let mut buf = [0u16; 260];
    ensure!(
        unsafe { IsUserAnAdmin() } != 0,
        "仅管理员可以设置系统服务授权"
    );
    ensure!(
        unsafe {
            SHGetFolderPathW(
                std::ptr::null_mut(),
                CSIDL_PROGRAM_FILES as i32,
                std::ptr::null_mut(),
                0,
                buf.as_mut_ptr(),
            )
        } == 0,
        "Program Files unavailable"
    );
    let base = PathBuf::from(std::ffi::OsString::from_wide(
        &buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())],
    ))
    .join("DeskLink");
    ensure!(crate::service::root()? == base, "请从已安装的服务目录授权");
    for dir in [&base, &base.join("state")] {
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & 0x400 == 0,
            "无效的服务目录"
        );
    }
    Ok(base)
}
#[cfg(all(windows, not(test)))]
pub(crate) fn approve_service() -> Result<()> {
    use windows_sys::{w, Win32::UI::WindowsAndMessaging::*};
    let base = service_installation_root()?;
    let path = path()?;
    let d = {
        let _guard = transaction(&path)?;
        Devices::load(&path)?
    };
    let import=std::env::args().nth(1).as_deref()==Some("--service-import");
    let mut selected=if import{d.clients.clone()}else{BTreeSet::new()};
    if !import {
    let log = fs::read_to_string(path.with_file_name("access.log")).unwrap_or_default();
    for key in &d.clients {
        let id = access::id(key);
        let ip = log.lines().rev().find_map(|l| {
            let mut fields = l.split_whitespace();
            fields.next()?;
            if fields.next()? != "desktop-open" || fields.next()? != id {
                return None;
            }
            fields.next()?.parse::<std::net::IpAddr>().ok()
        });
        let message=format!("允许此已配对设备在系统服务模式下连接？\n\n最近地址：{}\n指纹：{id}\n权限：{}\n\n仅批准你认识的设备。取消将中止整个配置。",ip.map(|i|i.to_string()).unwrap_or_else(||"未知".into()),d.policies.get(&id).map_or("full",String::as_str));
        let wide: Vec<_> = message.encode_utf16().chain([0]).collect();
        match unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide.as_ptr(),
                w!("DeskLink · 系统服务授权"),
                MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_SETFOREGROUND,
            )
        } {
            IDYES => {
                selected.insert(*key);
            }
            IDNO => (),
            _ => anyhow::bail!("已取消"),
        }
    }
    }
    ensure!(
        !selected.is_empty() || (import && d.password.is_some()),
        "请先设置共享密码或批准设备"
    );
    let _guard = transaction(&path)?;
    let current = Devices::load(&path)?;
    ensure!(
        current.secret == d.secret
            && selected.is_subset(&current.clients)
            && current.policies == d.policies,
        "设备授权已改变"
    );
    let mut machine = Devices {
        clients: selected,
        secret: d.secret,
        password: d.password,
        hosts: BTreeMap::new(),
        last: None,
        policies: d.policies,
    };
    let ids: BTreeSet<_> = machine.clients.iter().map(access::id).collect();
    machine.policies.retain(|k, _| ids.contains(k));
    save_service_snapshot(&machine, &base.join("state"))
}
#[cfg(all(windows, not(test)))]
fn save_service_snapshot(machine: &Devices, root: &Path) -> Result<()> {
    let bytes = zeroize::Zeroizing::new(serde_json::to_vec(machine)?);
    let sealed = vault::protect(&bytes, true, true)?;
    let dest = root.join("devices.vault");
    let tmp = root.join(format!("{:016x}.tmp", u64::from_be_bytes(random()?)));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    f.write_all(b"DLVAULT1")?;
    f.write_all(&sealed)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, dest)?;
    Ok(())
}

// 密码更新不覆盖已配对设备、权限、主机身份或目标历史；不同安装账号不得迁移身份。
#[cfg(any(windows, test))]
fn merge_service_password(user: &Devices, machine: &mut Devices) -> Result<()> {
    ensure!(
        user.secret == machine.secret,
        "请使用原安装账号同步共享密码"
    );
    ensure!(user.password.is_some(), "请先设置 DeskLink 共享密码");
    machine.password = user.password.clone();
    Ok(())
}
#[cfg(all(windows, not(test)))]
pub(crate) fn sync_service_password() -> Result<()> {
    let base = service_installation_root()?;
    let user_path = path()?;
    ensure!(user_path.is_file(), "请使用原安装账号同步共享密码");
    let user = {
        let _guard = transaction(&user_path)?;
        Devices::load(&user_path)?
    };
    let state = base.join("state");
    let machine_path = state.join("devices.vault");
    ensure!(machine_path.is_file(), "尚未安装系统服务");
    let _guard = transaction(&machine_path)?;
    let mut machine = Devices::load(&machine_path)?;
    merge_service_password(&user, &mut machine)?;
    save_service_snapshot(&machine, &state)?;
    access::audit("service-password-sync", "local", "administrator");
    println!("系统服务的密码配对已就绪，现有设备授权保持不变");
    Ok(())
}
#[cfg(all(test, not(target_os = "android")))]
#[test]
fn service_password_sync_preserves_identity_and_authorization() {
    let mut user = Devices {
        secret: [41; 32],
        password: Some(password::host::register("test-owner-password".into()).unwrap()),
        hosts: BTreeMap::new(),
        clients: BTreeSet::from([[3; 32]]),
        policies: BTreeMap::new(),
        last: Some("private-user-history".into()),
    };
    let mut machine = Devices {
        secret: user.secret,
        password: None,
        hosts: BTreeMap::new(),
        clients: BTreeSet::from([[4; 32]]),
        policies: BTreeMap::from([(access::id(&[4; 32]), "view".into())]),
        last: None,
    };
    merge_service_password(&user, &mut machine).unwrap();
    assert!(machine.password == user.password);
    assert!(machine.clients == BTreeSet::from([[4; 32]]));
    assert_eq!(machine.policies.get(&access::id(&[4; 32])).unwrap(), "view");
    assert!(machine.last.is_none() && machine.hosts.is_empty());
    let before = serde_json::to_vec(&machine).unwrap();
    user.secret = [99; 32];
    assert!(merge_service_password(&user, &mut machine).is_err());
    assert_eq!(serde_json::to_vec(&machine).unwrap(), before);
    user.secret = machine.secret;
    user.password = None;
    assert!(merge_service_password(&user, &mut machine).is_err());
    assert_eq!(serde_json::to_vec(&machine).unwrap(), before);
}
