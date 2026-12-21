//! 直连只传桌面和文件协议。使用 Noise XX 双向认证，未授权时绝不启动桌面进程。
use crate::wire::random;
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
        .find_map(
            |a| match TcpStream::connect_timeout(&a, Duration::from_secs(4)) {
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
            },
        )
        .with_context(|| format!("直连失败 · {host} (TCP {port}) · {why}"))?;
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
        "主机尚未设置共享密码或版本过旧，请使用 DeskLink 2.7 及以上版本"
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
