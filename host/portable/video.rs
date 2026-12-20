//! FFmpeg owns the platform capture device and encoder. AUDs delimit complete
//! Annex B access units even when a pipe read splits a start code.
use crate::{
    video::{Frame, Meta},
    wire::MAX_FRAME,
};
use anyhow::{ensure, Context, Result};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    time::Instant,
};

pub(crate) fn ffmpeg() -> Command {
    let path = std::env::var_os("DESKLINK_FFMPEG")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()?
                .parent()
                .map(|dir| {
                    dir.join(if cfg!(windows) {
                        "ffmpeg.exe"
                    } else {
                        "ffmpeg"
                    })
                })
                .filter(|f| f.is_file())
        })
        .or_else(|| {
            #[cfg(target_os = "macos")]
            for path in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
                if std::path::Path::new(path).is_file() {
                    return Some(path.into());
                }
            }
            None
        })
        .unwrap_or_else(|| "ffmpeg".into());
    let mut c = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    c
}
pub(crate) struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn start(size: (u16, u16), encoder: &str, rate: u8) -> Result<Process> {
    let (w, h) = size;
    #[cfg(target_os = "macos")]
    if encoder.ends_with("_sck") {
        let child = Command::new(std::env::current_exe()?)
            .arg("--capture-vt")
            .arg(w.to_string())
            .arg(h.to_string())
            .arg(if encoder.starts_with("hevc") {
                "1"
            } else {
                "0"
            })
            .arg(rate.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        return Ok(Process(child));
    }
    let mut c = ffmpeg();
    #[cfg(windows)]
    c.args([
        "-f",
        "gdigrab",
        "-framerate",
        "60",
        "-draw_mouse",
        "1",
        "-offset_x",
        "0",
        "-offset_y",
        "0",
        "-video_size",
        &format!("{w}x{h}"),
        "-i",
        "desktop",
    ]);
    #[cfg(target_os = "macos")]
    c.args([
        "-f",
        "avfoundation",
        "-capture_cursor",
        "1",
        "-framerate",
        "60",
        "-pixel_format",
        "nv12",
        "-i",
        "Capture screen 0:none",
    ]);
    #[cfg(not(any(windows, target_os = "macos")))]
    c.args([
        "-re",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size={w}x{h}:rate=60"),
    ]);
    let hevc = encoder.starts_with("hevc");
    let fmt = if hevc { "hevc" } else { "h264" };
    let pixel = if encoder == "libx264" {
        "yuv420p"
    } else {
        "nv12"
    };
    c.args([
        "-an",
        "-vf",
        &format!("scale={w}:{h}:flags=fast_bilinear,format={pixel},setpts=N/(60*TB)"),
        "-fps_mode",
        "passthrough",
        "-c:v",
        encoder,
    ]);
    match encoder {
        "libx264" => {
            c.args([
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-x264-params",
                "scenecut=0",
            ]);
        }
        s if s.ends_with("_videotoolbox") => {
            c.args(["-realtime", "1", "-allow_sw", "0"]);
        }
        s if s.ends_with("_nvenc") => {
            c.args(["-preset", "p2", "-tune", "ull", "-zerolatency", "1"]);
        }
        s if s.ends_with("_qsv") => {
            c.args(["-async_depth", "1", "-look_ahead", "0"]);
        }
        s if s.ends_with("_amf") => {
            c.args(["-usage", "ultralowlatency"]);
        }
        _ => anyhow::bail!("未知编码器"),
    }
    let bitrate = format!("{rate}M");
    let p = c
        .args([
            "-bf",
            "0",
            "-g",
            if cfg!(target_os = "macos") {
                "30"
            } else {
                "60"
            },
            "-b:v",
            &bitrate,
            "-maxrate",
            &bitrate,
            "-bufsize",
            &format!("{}k", rate as u32 * 160),
            "-bsf:v",
            &format!("{fmt}_metadata=aud=insert"),
            "-flush_packets",
            "1",
            "-f",
            fmt,
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("无法启动 FFmpeg，检查安装路径")?;
    Ok(Process(p))
}
pub fn frames(
    mut r: impl Read,
    hevc: bool,
    (w, h): (u16, u16),
    mut send: impl FnMut(Frame) -> bool,
) -> Result<()> {
    let mut data = Vec::new();
    let mut pos = 0;
    let mut key = false;
    let mut picture = false;
    let mut chunk = vec![0u8; 65536];
    loop {
        let n = r.read(&mut chunk)?;
        let eof = n == 0;
        data.extend_from_slice(&chunk[..n]);
        loop {
            let Some(delta) = memchr::memmem::find(&data[pos..], &[0, 0, 1]) else {
                pos = pos.max(data.len().saturating_sub(2));
                break;
            };
            let at = pos + delta;
            if at + 3 == data.len() {
                pos = at;
                break;
            }
            let byte = data[at + 3];
            let kind = if hevc { (byte >> 1) & 63 } else { byte & 31 };
            let boundary = kind == if hevc { 35 } else { 9 };
            if picture && boundary {
                let end = at - usize::from(at > 0 && data[at - 1] == 0);
                let rest = data.split_off(end);
                let frame = std::mem::replace(&mut data, rest);
                if !send(unit(frame, w, h, key, hevc)) {
                    return Ok(());
                }
                key = false;
                picture = false;
                pos = at + 4 - end;
            } else {
                pos = at + 4;
            }
            if hevc {
                key |= (16..=21).contains(&kind);
                picture |= kind <= 31;
            } else {
                key |= kind == 5;
                picture |= (1..=5).contains(&kind);
            }
        }
        ensure!(data.len() <= MAX_FRAME, "视频帧超过限制或缺少 AUD");
        if eof {
            if picture {
                send(unit(data, w, h, key, hevc));
            }
            return Ok(());
        }
    }
}
fn unit(data: Vec<u8>, w: u16, h: u16, key: bool, hevc: bool) -> Frame {
    Frame {
        m: Meta {
            id: 0,
            size: data.len(),
            w,
            h,
            key,
            hevc,
            rate: 0,
        },
        data,
        arrived: Instant::now(),
    }
}

#[test]
fn split_start_codes() {
    use std::io::Cursor;
    for hevc in [false, true] {
        let mut stream = vec![];
        for i in 0..3 {
            stream.extend([
                0,
                0,
                0,
                1,
                if hevc { 70 } else { 9 },
                1,
                80,
                0,
                0,
                1,
                match (hevc, i) {
                    (true, 0) => 38,
                    (true, _) => 2,
                    (false, 0) => 101,
                    _ => 65,
                },
                1,
                128,
            ]);
        }
        struct Byte(Cursor<Vec<u8>>);
        impl Read for Byte {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                self.0.read(&mut b[..1])
            }
        }
        let mut result = vec![];
        frames(Byte(Cursor::new(stream.clone())), hevc, (32, 32), |f| {
            result.push(f);
            true
        })
        .unwrap();
        assert_eq!(
            result.iter().map(|f| f.m.key).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(
            result.into_iter().flat_map(|f| f.data).collect::<Vec<_>>(),
            stream
        );
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn capture_entry() -> Result<()> {
    extern "C" {
        fn dl_capture_main(w: i32, h: i32, hevc: i32, rate: i32) -> i32;
    }
    let v = std::env::args()
        .skip(2)
        .map(|arg| arg.parse::<i32>())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [w, h, codec, rate] = v[..] else {
        anyhow::bail!("无效采集参数")
    };
    ensure!(
        (2..=3840).contains(&w) && (2..=3840).contains(&h) && (8..=160).contains(&rate),
        "无效采集尺寸或码率"
    );
    ensure!(
        unsafe { dl_capture_main(w, h, codec, rate) } == 0,
        "系统采集异常"
    );
    Ok(())
}

pub(super) fn receive(
    mut r: impl Read,
    hevc: bool,
    size: (u16, u16),
    native: bool,
    mut send: impl FnMut(Frame) -> bool,
) -> Result<()> {
    if !native {
        return frames(r, hevc, size, send);
    }
    loop {
        let mut header = [0; 4];
        r.read_exact(&mut header)?;
        let word = u32::from_be_bytes(header);
        let len = (word & 0x7fff_ffff) as usize;
        ensure!((5..=MAX_FRAME).contains(&len), "无效采集帧长度");
        let mut data = vec![0; len];
        r.read_exact(&mut data)?;
        if !send(unit(data, size.0, size.1, word >> 31 != 0, hevc)) {
            return Ok(());
        }
    }
}

#[test]
fn native_packets_delivered_without_waiting_for_next_frame() {
    let mut data = Vec::new();
    for key in [true, false, true] {
        let len = if key { 0x80000006u32 } else { 6 };
        data.extend(len.to_be_bytes());
        data.extend([0, 0, 0, 1, 0x26, 1]);
    }
    let mut keys = Vec::new();
    receive(&data[..], true, (3840, 2160), true, |f| {
        assert_eq!(f.data.len(), 6);
        keys.push(f.m.key);
        keys.len() < 3
    })
    .unwrap();
    assert_eq!(keys, [true, false, true]);
    assert!(receive(&[0xff; 4][..], true, (3840, 2160), true, |_| true).is_err());
}
