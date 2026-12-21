use anyhow::{ensure, Result};
use desklink::{files::*, wire::*};
use std::{
    io::{Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};
pub struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn helper(action: &str) -> Command {
    let mut c = Command::new("./desklink-share");
    c.arg(action)
        .env("QT_QPA_PLATFORM", "xcb")
        .env("QT_ACCESSIBILITY", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    c
}
pub fn sync(out: Output) -> Result<Process> {
    let mut p = Process(helper("sync").stdin(Stdio::piped()).spawn()?);
    let mut r = p.0.stdout.take().unwrap();
    thread::spawn(move || {
        let mut h = [0; 4];
        while r.read_exact(&mut h).is_ok() {
            let len = be32(&h) as usize;
            if !(4..=MAX_CLIP + 5).contains(&len) {
                break;
            }
            let mut b = vec![0; len];
            if r.read_exact(&mut b).is_err()
                || (len != 4 && !valid_clip(&b[4..]))
                || send(&out, CLIP, &[], &b).is_err()
            {
                break;
            }
        }
    });
    Ok(p)
}
pub fn set_clip(
    sync: &mut Option<Process>,
    holder: &mut Option<Process>,
    kind: u8,
    b: &[u8],
) -> Result<()> {
    if kind == CLIP {
        ensure!(b.len() > 4 && valid_clip(&b[4..]), "invalid clipboard");
        if let Some(p) = sync {
            let w = p.0.stdin.as_mut().unwrap();
            w.write_all(&(b.len() as u32).to_be_bytes())?;
            w.write_all(b)?;
        }
    } else {
        ensure!(valid_clip(b), "invalid clipboard");
        let mut p = Process(
            helper(if kind == PASTE { "paste" } else { "write" })
                .stdin(Stdio::piped())
                .spawn()?,
        );
        p.0.stdin.take().unwrap().write_all(b)?;
        *holder = Some(p);
    }
    Ok(())
}
pub fn copy(out: Output, capture: bool) {
    thread::spawn(move || {
        let result = helper(if capture { "capture" } else { "read" }).output();
        if let Ok(o) = result {
            if o.status.success() && valid_clip(&o.stdout) {
                let _ = send(&out, MANUAL, &[], &o.stdout);
                return;
            }
        }
        let _ = control(&out, &Cmd::Status("未读取到文本或图片".into()));
    });
}
pub fn audio(out: Output) -> Result<Process> {
    let sink = Command::new("pactl")
        .args(["get-default-sink"])
        .stdin(Stdio::null())
        .output()?;
    ensure!(sink.status.success(), "pactl");
    let mut p = Process(
        Command::new("parec")
            .arg(format!(
                "--device={}.monitor",
                std::str::from_utf8(&sink.stdout)?.trim()
            ))
            .args([
                "--rate=48000",
                "--channels=2",
                "--format=s16le",
                "--latency-msec=20",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut r = p.0.stdout.take().unwrap();
    thread::spawn(move || {
        let mut b = [0; 3840];
        while r.read_exact(&mut b).is_ok() {
            if send(&out, AUDIO, &[], &b).is_err() {
                break;
            }
        }
    });
    Ok(p)
}
pub fn relay(path: &Path) -> Result<()> {
    let mut socket = UnixStream::connect(path)?;
    let mut peer = socket.try_clone()?;
    thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut peer);
        let _ = peer.shutdown(std::net::Shutdown::Write);
    });
    std::io::copy(&mut socket, &mut std::io::stdout())?;
    Ok(())
}
pub fn files(path: &Path, key: [u8; 32], offers: super::drag::Offers) -> Result<()> {
    let listener = UnixListener::bind(path)?;
    thread::spawn(move || {
        for s in listener.incoming().flatten() {
            if let Err(e) = file_job(s, &key, &offers) {
                eprintln!("file transfer interrupted: {e}")
            }
        }
    });
    Ok(())
}
fn file_job(mut s: UnixStream, key: &[u8; 32], offers: &super::drag::Offers) -> Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut auth = [0; 32];
    s.read_exact(&mut auth)?;
    ensure!(&auth == key, "wrong session");
    s.set_read_timeout(Some(Duration::from_secs(120)))?;
    s.set_write_timeout(Some(Duration::from_secs(90)))?;
    let mut request = [0; 5];
    s.read_exact(&mut request)?;
    let mut cb = |_, _, _, _| Ok(());
    if request[0] == 3 {
        let mut id = [0; 8];
        let mut idx = [0; 2];
        s.read_exact(&mut id)?;
        s.read_exact(&mut idx)?;
        let path = offers.take(u64::from_be_bytes(id), be16(&idx) as usize)?;
        send_files(&mut s, &[path], be32(&request[1..]).min(2500), &mut cb)?;
    } else if request[0] == 4 {
        use super::drop_target::{deliver, locate, Target};
        let mut xy = [0; 4];
        s.read_exact(&mut xy)?;
        let point = [be16(&xy[..2]), be16(&xy[2..])];
        let target = if offers.enabled.load(std::sync::atomic::Ordering::Acquire) {
            locate(point).ok().flatten()
        } else {
            None
        };
        let (dir, mut result) = match &target {
            Some(t @ Target::Folder { dolphin: true, .. }) => {
                match super::drop_target::dolphin_directory(t, point) {
                    Ok(dir) => (dir, 3),
                    Err(e) => {
                        eprintln!("Dolphin drop unavailable: {e}");
                        (downloads()?, 0)
                    }
                }
            }
            Some(Target::Desktop(desktop))
                if desktop.symlink_metadata().is_ok_and(|m| m.is_dir()) =>
            {
                (desktop.clone(), 2)
            }
            _ => (downloads()?, 0),
        };
        let files = receive_files(&mut s, &dir, &mut cb)?;
        if let Some(ref folder @ Target::Folder { dolphin: false, .. }) = target {
            if deliver(folder, point, &files).unwrap_or(false) {
                result = 1
            }
        }
        eprintln!("drop received={} target={result}", files.len());
        s.write_all(&[b'O', b'K', result])?;
    } else if request[0] == 1 {
        receive_files(&mut s, &downloads()?, &mut cb)?;
        s.write_all(b"OK")?
    } else {
        ensure!(request[0] == 2, "invalid action");
        let mut p = Process(helper("choose").spawn()?);
        let mut r = p.0.stdout.take().unwrap();
        let mut data = Vec::new();
        // Cancel an open picker if the file channel disappears.
        loop {
            let mut fds = [
                libc::pollfd {
                    fd: std::os::fd::AsRawFd::as_raw_fd(&s),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: std::os::fd::AsRawFd::as_raw_fd(&r),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, 1000) } < 0 {
                continue;
            }
            if fds[0].revents != 0 {
                return Ok(());
            }
            if fds[1].revents != 0 {
                r.read_to_end(&mut data)?;
                break;
            }
        }
        let paths: Vec<std::path::PathBuf> = serde_json::from_slice(&data)?;
        if paths.is_empty() {
            s.write_all(&[0, 0])?
        } else {
            send_files(&mut s, &paths, be32(&request[1..]).min(2500), &mut cb)?
        }
    }
    Ok(())
}
