use super::*;
use crate::portable::video::{ffmpeg, Process};
use std::{
    io::{Read, Write},
    process::Stdio,
    sync::mpsc::Receiver,
};

pub(super) fn run(
    frames: Receiver<Frame>,
    tx: Sender<Action>,
    latest: Latest,
    hwnd: usize,
    target: usize,
) -> Result<()> {
    #[cfg(win_d3d11)]
    let first = if target != 0 {
        match gpu::run(&frames, &tx, &latest, hwnd, target) {
            Ok(None) => return Ok(()),
            Ok(Some(key)) => Some(key),
            Err(error) => {
                eprintln!("video_fallback {error:#}");
                let _ = tx.send(Action::Cmd(Cmd::Refresh));
                None
            }
        }
    } else {
        None
    };
    #[cfg(not(win_d3d11))]
    let (first, _) = (None, target);
    legacy(first, frames, tx, latest, hwnd)
}

fn legacy(
    first: Option<Frame>,
    frames: Receiver<Frame>,
    tx: Sender<Action>,
    latest: Latest,
    hwnd: usize,
) -> Result<()> {
    let mut stream = None;
    let mut previous = 0u32;
    let mut generation = 0;
    let mut last_request: Option<Instant> = None;
    let current = Arc::new(std::sync::atomic::AtomicU64::new(0));
    for f in first.into_iter().chain(frames) {
        let spec = (f.m.w, f.m.h, f.m.hevc);
        if stream.as_ref().is_some_and(|(fmt, _): &(_, Process)| {
            *fmt != spec || previous.wrapping_add(1) != f.m.id
        }) {
            current.store(0, Ordering::Release);
            stream = None;
        }
        previous = f.m.id;
        if stream.is_none() {
            if !f.m.key {
                if last_request.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
                    let _ = tx.send(Action::Cmd(Cmd::Refresh));
                    last_request = Some(Instant::now());
                }
                continue;
            }
            last_request = None;
            let (w, h, hevc) = spec;
            ensure!(
                w > 0 && h > 0 && w as usize * h as usize <= 33_554_432,
                "画面尺寸超出限制"
            );
            generation += 1;
            current.store(generation, std::sync::atomic::Ordering::Release);
            let mut c = ffmpeg();
            c.args([
                "-hwaccel",
                "auto",
                "-threads",
                "4",
                "-flags",
                "low_delay",
                "-probesize",
                "32",
                "-analyzeduration",
                "0",
                "-f",
                if hevc { "hevc" } else { "h264" },
                "-i",
                "pipe:0",
                "-an",
                "-vf",
                &format!("scale={w}:{h}:flags=fast_bilinear"),
                "-pix_fmt",
                "bgra",
                "-threads",
                "1",
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "pipe:1",
            ]);
            let mut child = Process(
                c.stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .context("无法启动 FFmpeg 解码器")?,
            );
            let mut output = child.0.stdout.take().unwrap();
            let slot = latest.clone();
            let active = current.clone();
            thread::spawn(move || {
                let len = w as usize * h as usize * 4;
                let mut pixels = vec![0u8; len];
                while output.read_exact(&mut pixels).is_ok() {
                    let mut guard = slot.image.lock().unwrap();
                    if generation != active.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let old = guard.replace(Image {
                        w: w as i32,
                        h: h as i32,
                        pixels: Pixels::Bgra(pixels),
                    });
                    drop(guard);
                    if old.is_none() {
                        unsafe {
                            PostMessageW(hwnd as HWND, PRESENT, 0, 0);
                        }
                    }
                    pixels = old
                        .and_then(|f| match f.pixels {
                            Pixels::Bgra(data) => Some(data),
                            #[cfg(win_d3d11)]
                            Pixels::Texture { .. } => None,
                        })
                        .filter(|v| v.len() == len)
                        .unwrap_or_else(|| vec![0; len]);
                }
            });
            stream = Some((spec, child));
        }
        let p = &mut stream.as_mut().unwrap().1 .0;
        p.stdin
            .as_mut()
            .unwrap()
            .write_all(&f.data)
            .context("视频解码中断")?;
    }
    Ok(())
}
