use super::*;
use anyhow::bail;
#[cfg(target_os = "macos")]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
use std::{
    net::TcpListener,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    thread,
    time::Instant,
};

fn approve(peer: &str, code: &str) -> bool {
    let Ok(grant) = access::initial() else {
        return false;
    };
    let text=format!("设备 {peer} 请求连接。权限 {grant}（full 含控制、剪贴板、文件和音频，view 仅观看）。\n请在另一端核对配对码 {code}。\n仅在本人发起且两端一致时授权。");
    #[cfg(target_os = "linux")]
    {
        let r = Command::new("/usr/bin/zenity")
            .args([
                "--question",
                "--default-cancel",
                "--timeout=55",
                "--title=DeskLink",
                "--text",
                &text,
            ])
            .status();
        r.is_ok_and(|v| v.success())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/osascript").args(["-e",&format!("display dialog \"{text}\" buttons {{\"拒绝\",\"授权\"}} default button 1 cancel button 1 giving up after 55")]).output().is_ok_and(|v|v.status.success() && String::from_utf8_lossy(&v.stdout).contains("授权"))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let msg: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                msg.as_ptr(),
                windows_sys::w!("DeskLink"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            ) == IDYES
        }
    }
}

// 只有两端核对本次握手的短码并明确同意才写入授权。文件通道不能触发新授权。
pub(super) fn authorize(
    s: &mut Session,
    p: &Path,
    open: bool,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<(bool, String)> {
    let known = s.trust(p, None, false)?;
    let mut flags = [0; 2];
    s.r.read_exact(&mut flags)?;
    let pair = !known || flags[0] != 0;
    if flags[1] != 0
        && known
        && !access::Policy::get(&vault::decode(&fs::read(p)?)?, &s.peer)?.files
    {
        s.w.write_all(&[0, 0])?;
        bail!("此设备未授权文件传输");
    }
    if pair && (!open || flags[1] != 0) {
        s.w.write_all(&[0, 0])?;
        bail!("未开放配对")
    }
    let platform = if cfg!(windows) {
        2
    } else if cfg!(target_os = "macos") {
        3
    } else {
        1
    };
    s.w.write_all(&[platform, pair as u8])?;
    let allow = !pair || confirm(&s.code);
    let mut request = [0; 5];
    s.r.read_exact(&mut request)?;
    if !allow || request[0] != flags[1] || request[0] > 1 {
        s.w.write_all(&[0])?;
        bail!("已拒绝授权")
    }
    if !known {
        s.trust(p, None, true)?;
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
fn handle(tcp: TcpStream, until: Instant) -> Result<()> {
    let peer = tcp.peer_addr()?.ip().to_canonical().to_string();
    let p = path()?;
    let mut s = handshake(tcp, false, &identity(&p)?)?;
    static ASKING: AtomicBool = AtomicBool::new(false);
    let device = access::id(&s.peer);
    let (files, ticket) = authorize(&mut s, &p, Instant::now() < until, |code| {
        if ASKING.swap(true, Ordering::AcqRel) {
            return false;
        }
        let yes = approve(&format!("{peer} · {device}"), code);
        ASKING.store(false, Ordering::Release);
        if yes {
            access::audit("confirmed", &device, &peer);
        }
        yes
    })
    .inspect_err(|_| access::audit("denied", &device, &peer))?;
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
    let mut buf = vec![0; 65519];
    let result = (|| -> io::Result<()> {
        loop {
            let n = output.read(&mut buf)?;
            if n == 0 {
                return Ok(());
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
pub fn serve(port: u16, pair: bool) -> Result<()> {
    let networks = access::Networks::configured()?;
    access::initial()?;
    let _ = identity(&path()?)?;
    let listeners = if let Ok(bind) = std::env::var("DESKLINK_BIND") {
        vec![TcpListener::bind((
            bind.parse::<std::net::IpAddr>()?,
            port,
        ))?]
    } else {
        let v6 = TcpListener::bind(("::", port));
        let v4 = TcpListener::bind(("0.0.0.0", port));
        [v4, v6].into_iter().flatten().collect()
    };
    ensure!(!listeners.is_empty(), "无法监听端口 {port}");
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
    let until = Instant::now() + Duration::from_secs(if pair { 120 } else { 0 });
    eprintln!(
        "DeskLink · TCP {port} · {} · 关闭进程停止共享",
        if pair {
            "120 秒内允许请求配对"
        } else {
            "仅已配对设备"
        }
    );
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
                        if let Err(e) = handle(socket, until) {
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
