use super::{helpers::Process, Event};
use anyhow::{ensure, Result};
pub use desklink::link::{target, Link};
use desklink::{video::*, wire::*};
use std::{
    io::{Read, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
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
        high_refresh: bool,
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
            grab.args([
                target(codec, rate).to_string().as_str(),
                if high_refresh { "120" } else { "60" },
                backend,
            ])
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
                        high_refresh,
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
