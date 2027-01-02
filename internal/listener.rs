use super::*;
use anyhow::bail;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::{
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

#[cfg(any(windows, test))]
#[path = "stream_pacer.rs"]
mod stream_pacer;

pub(super) fn authorize(s: &mut Session, p: &Path) -> Result<(bool, String)> {
    let mut flags = [0; 2];
    s.r.read_exact(&mut flags)?;
    ensure!(flags[0] <= 3 && flags[1] <= 1, "无效连接请求");
    let (known, password) = {
        let _guard = transaction(p)?;
        let d = Devices::load(p)?;
        ensure!(d.secret == s.local, "设备身份已变化");
        let known = d.clients.contains(&s.peer);
        if flags[1] != 0
            && (!known || flags[0] & 1 != 0 || !access::Policy::get(&d, &s.peer)?.files)
        {
            s.w.write_all(&[0, 0])?;
            bail!("未授权文件通道");
        }
        (known, d.password)
    };
    let enroll = !known || flags[0] & 1 != 0;
    if enroll && (flags[0] & 2 == 0 || password.is_none()) {
        s.w.write_all(&[0, 0])?;
        bail!("未设置密码或客户端版本过旧")
    }
    let platform = if cfg!(windows) {
        2
    } else if cfg!(target_os = "macos") {
        3
    } else {
        1
    };
    s.w.write_all(&[platform, if enroll { 2 } else { 0 }])?;
    if enroll {
        s.r.tcp.set_read_timeout(Some(Duration::from_secs(150)))?;
        password::host::verify(s, password.as_ref().context("未设置密码")?)?;
        s.r.tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    }
    let mut request = [0; 5];
    s.r.read_exact(&mut request)?;
    if request[0] != flags[1] || request[0] > 1 {
        s.w.write_all(&[0])?;
        bail!("已拒绝授权")
    }
    if enroll {
        // 用户输入期间可能发生密码变更、撤销或身份重置，提交前持锁复查。
        let _guard = transaction(p)?;
        let mut d = Devices::load(p)?;
        ensure!(
            d.secret == s.local
                && d.password == password
                && (!known || d.clients.contains(&s.peer)),
            "授权已变化，请重新连接"
        );
        if d.clients.insert(s.peer) {
            let id = access::id(&s.peer);
            d.policies.insert(id.clone(), access::initial()?);
            d.save(p, false)?;
            access::audit("enrolled", &id, &s.r.tcp.peer_addr()?.ip().to_string());
        }
    }
    s.w.write_all(&[1])?;
    s.r.tcp
        .set_read_timeout(Some(Duration::from_secs(if request[0] == 1 {
            120
        } else {
            75
        })))?;
    Ok((
        request[0] == 1,
        format!("x870.{:08x}", u32::from_be_bytes(request[1..].try_into()?)),
    ))
}

#[cfg(target_os = "linux")]
fn backend(files: bool, ticket: &str, peer: &str) -> Result<Command> {
    let exe = std::env::current_exe()?;
    let base = exe.parent().unwrap();
    let dir = if base.join("runtime/desklink-video-session").exists() {
        base.join("runtime")
    } else if base.join("desklink-video-session").exists() {
        base.to_owned()
    } else {
        PathBuf::from(std::env::var_os("HOME").context("用户目录不可用")?)
            .join(".local/opt/desklink-rs")
    };
    let mut cmd = if files {
        let mut c = Command::new(dir.join("desklink-media"));
        c.args(["files", ticket]);
        c
    } else {
        let mut c = Command::new(dir.join("desklink-video-session"));
        c.args(["open", ticket, "49215"]);
        c
    };
    cmd.current_dir(&dir).env("SSH_CONNECTION", peer);
    Ok(cmd)
}
fn handle(tcp: TcpStream) -> Result<()> {
    let peer = tcp.peer_addr()?.ip().to_canonical().to_string();
    let p = path()?;
    let mut s = handshake(tcp, false, &identity(&p)?)?;
    let device = access::id(&s.peer);
    let (files, ticket) =
        authorize(&mut s, &p).inspect_err(|_| access::audit("denied", &device, &peer))?;
    let (policy, _watch) = access::watch(&p, s.peer, &s.guard.0)?;
    ensure!(!files || policy.files, "文件未授权");
    access::audit(
        if files { "file-open" } else { "desktop-open" },
        &device,
        &peer,
    );
    #[cfg(target_os = "linux")]
    let (mut proc, mut input, mut output) = {
        let mut proc = backend(files, &ticket, &peer)?
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = proc.stdin.take().unwrap();
        let output = proc.stdout.take().unwrap();
        (proc, input, output)
    };
    // Windows 和 macOS 直接复用进程内的主机会话，无需为每个通道拉起第二个程序。
    #[cfg(any(windows, target_os = "macos"))]
    let (mut input, mut output) = {
        let _ = ticket;
        #[cfg(windows)]
        let socket = if crate::service::active() {
            match crate::service::connect(files) {
                Ok(socket) => socket,
                Err(_) if !files => {
                    let out = crate::wire::output(s.w);
                    out.lock().unwrap().write_all(crate::wire::MAGIC)?;
                    return crate::wire::control(
                        &out,
                        &crate::wire::Cmd::Error(
                            "桌面服务正在切换或不可用，请稍后重试".into(),
                        ),
                    );
                }
                Err(e) => return Err(e),
            }
        } else {
            crate::portable::local_stream(files)?
        };
        #[cfg(target_os = "macos")]
        let socket = crate::portable::local_stream(files)?;
        (socket.try_clone()?, socket)
    };
    // 对端关闭时先关闭后台进程的输入，让原桌面清理逻辑释放按键并恢复屏幕。
    thread::spawn(move || {
        if files {
            let _ = io::copy(&mut s.r, &mut input);
        } else {
            let _ = policy.forward(&mut s.r, &mut input);
        }
        #[cfg(any(windows, target_os = "macos"))]
        let _ = input.shutdown(Shutdown::Write);
    });
    // 只调节被控端发往客户端的桌面流，文件连接和反向键鼠消息保持独立。
    #[cfg(windows)]
    let mut pacer = (!files).then(stream_pacer::StreamPacer::default);
    let mut buf = vec![0; 65519];
    let result = (|| -> io::Result<()> {
        loop {
            let n = output.read(&mut buf)?;
            if n == 0 {
                return Ok(());
            }
            #[cfg(windows)]
            if pacer.as_mut().is_some_and(|p| !p.before_write(&s.w.tcp, n)) {
                pacer = None;
            }
            s.w.write_all(&buf[..n])?;
        }
    })();
    access::audit(
        if files { "file-close" } else { "desktop-close" },
        &device,
        &peer,
    );
    drop(s.guard);
    drop(output);
    #[cfg(target_os = "linux")]
    let _ = proc.wait();
    result?;
    Ok(())
}
fn bind_addresses(bind: &str, port: u16) -> Result<Vec<TcpListener>> {
    let mut addresses = Vec::new();
    for item in bind.split(',') {
        let ip = item
            .trim()
            .parse::<std::net::IpAddr>()
            .context("DESKLINK_BIND 需要逗号分隔的 IP 地址")?;
        if !addresses.contains(&ip) {
            addresses.push(ip);
        }
    }
    addresses
        .into_iter()
        .map(|ip| {
            let addr = std::net::SocketAddr::new(ip, port);
            TcpListener::bind(addr).with_context(|| format!("无法监听 {addr}"))
        })
        .collect()
}

#[cfg(test)]
#[test]
fn explicit_bind_list() {
    assert!(bind_addresses("127.0.0.1,", 0).is_err());
    assert!(bind_addresses("bad", 0).is_err());
    let v = bind_addresses("127.0.0.1, 127.0.0.1", 0).unwrap();
    assert_eq!(v.len(), 1);
    if TcpListener::bind(("::1", 0)).is_ok() {
        let v = bind_addresses("127.0.0.1, ::1", 0).unwrap();
        assert_eq!(v.len(), 2);
        for listener in v {
            let _client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            listener.accept().unwrap();
        }
    }
}

pub fn serve(port: u16) -> Result<()> {
    let networks = access::Networks::configured()?;
    access::initial()?;
    let _ = identity(&path()?)?;
    let listeners = match std::env::var("DESKLINK_BIND") {
        Ok(bind) => bind_addresses(&bind, port)?,
        Err(std::env::VarError::NotPresent) => {
            let v6 = TcpListener::bind(("::", port));
            let v4 = TcpListener::bind(("0.0.0.0", port));
            [v4, v6].into_iter().flatten().collect()
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(!listeners.is_empty(), "无法监听端口 {port}");
    #[cfg(windows)]
    crate::service::ready();
    for listener in &listeners {
        eprintln!("DeskLink listening {}", listener.local_addr()?);
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--pair-ui")) {
        // 只有监听成功才通知启动窗口。窗口意外退出时管道 EOF，不能遗留无人看管的共享。
        thread::spawn(|| {
            let mut byte = [0];
            let _ = io::stdin().read(&mut byte);
            std::process::exit(0);
        });
        let mut ready = io::stdout().lock();
        ready.write_all(b"READY\n")?;
        ready.flush()?;
    }
    eprintln!("DeskLink · TCP {port} · 新设备需共享密码，已授权设备自动连接");
    static ACTIVE: AtomicUsize = AtomicUsize::new(0);
    thread::scope(|scope| {
        for listener in listeners {
            let networks = &networks;
            scope.spawn(move || {
                for socket in listener.incoming().flatten() {
                    if !socket.peer_addr().is_ok_and(|a| networks.allows(a.ip())) {
                        continue;
                    }
                    if ACTIVE
                        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                            (n < 16).then_some(n + 1)
                        })
                        .is_err()
                    {
                        continue;
                    }

                    thread::spawn(move || {
                        if let Err(e) = handle(socket) {
                            eprintln!("DeskLink 会话结束 · {e}");
                        }
                        ACTIVE.fetch_sub(1, Ordering::Relaxed);
                    });
                }
            });
        }
    });
    Ok(())
}
