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
#[cfg(native_amf)]
pub(super) struct PipeClock {
    timer: std::os::windows::io::OwnedHandle,
    state: [i64; 2],
}

#[cfg(native_amf)]
impl PipeClock {
    pub(super) fn new(encoder: &str, size: (u16, u16)) -> Option<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::{
            CreateWaitableTimerExW, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS,
        };
        if encoder != "h264_x264_native_dxgi" || size != (3840, 2160) {
            return None;
        }
        // 先创建计时器再告知子进程。失败时由原有编码端负责节拍，独立采集入口不受影响。
        let timer = unsafe {
            CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        if timer.is_null() {
            return None;
        }
        Some(Self {
            timer: unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(timer) },
            state: [0; 2],
        })
    }

    pub(super) fn wait(&mut self) {
        use std::os::windows::io::AsRawHandle;
        extern "C" {
            fn dl_pace_read(timer: *mut std::ffi::c_void, state: *mut i64);
        }
        // 仅借用当前读取线程持有的句柄和两个时钟值，不保留跨调用指针。
        unsafe { dl_pace_read(self.timer.as_raw_handle(), self.state.as_mut_ptr()) }
    }
}

pub(crate) struct Process(pub Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn start(
    #[cfg(target_os = "macos")] local_cursor: bool,
    size: (u16, u16),
    encoder: &str,
    rate: u8,
    _high: bool,
    _reader_paces: bool,
) -> Result<Process> {
    let (w, h) = size;
    #[cfg(native_amf)]
    if matches!(encoder, "hevc_amf_native_dxgi" | "h264_x264_native_dxgi") {
        use std::os::windows::process::CommandExt;
        let child = Command::new(std::env::current_exe()?)
            .arg(if encoder.starts_with("hevc") {
                "--capture-amf"
            } else {
                "--capture-cpu"
            })
            .args([w.to_string(), h.to_string(), rate.to_string()])
            .args(_reader_paces.then_some("--pace-reader"))
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        return Ok(Process(child));
    }
    #[cfg(target_os = "macos")]
    if encoder.ends_with("_sck") {
        let child = Command::new(std::env::current_exe()?)
            .env(
                "DESKLINK_SCK_LOCAL_CURSOR",
                if local_cursor { "1" } else { "0" },
            )
            .arg("--capture-vt")
            .arg(w.to_string())
            .arg(h.to_string())
            .arg(if encoder.starts_with("hevc") {
                "1"
            } else {
                "0"
            })
            .arg(rate.to_string())
            .arg(if _high { "120" } else { "60" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        return Ok(Process(child));
    }
    let mut c = ffmpeg();
    let dxgi = cfg!(windows) && encoder.ends_with("_dxgi");
    let sized = dxgi && encoder == "hevc_amf_sized_dxgi";
    let encoder = if sized {
        "hevc_amf"
    } else {
        encoder.strip_suffix("_dxgi").unwrap_or(encoder)
    };
    #[cfg(windows)]
    if sized {
        // Keep capture and the AMF hardware frames in a single graph.
        c.args([
            "-filter_complex",
            &format!(
                "ddagrab=framerate=60:video_size={w}x{h}:draw_mouse=1,setpts=N/(60*TB)[video]"
            ),
            "-map",
            "[video]",
        ]);
    } else if dxgi {
        c.args([
            "-f",
            "lavfi",
            "-i",
            &format!("ddagrab=framerate=60:video_size={w}x{h}:draw_mouse=1"),
        ]);
    } else {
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
    }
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
    let filter = if dxgi && (encoder.ends_with("_amf") || encoder.ends_with("_nvenc")) {
        "setpts=N/(60*TB)".to_owned()
    } else if dxgi {
        format!("hwdownload,format=bgra,format={pixel},setpts=N/(60*TB)")
    } else {
        format!("scale={w}:{h}:flags=fast_bilinear,format={pixel},setpts=N/(60*TB)")
    };
    if !sized {
        c.args(["-vf", &filter]);
    }
    c.args(["-an", "-fps_mode", "passthrough", "-c:v", encoder]);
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
    if dxgi && encoder.ends_with("_amf") {
        // Native AUD avoids hevc_metadata rejecting the first AMF packet
        // before VPS is available. Repeat parameter sets at every IDR.
        c.args([
            "-aud",
            "1",
            "-quality",
            "speed",
            "-latency",
            "1",
            // On the sized DXGI path, leave AMF room to overlap input
            // submission and output retrieval under concurrent 4K playback.
            "-async_depth",
            if sized { "4" } else { "1" },
        ]);
        if hevc {
            c.args(["-header_insertion_mode", "idr"]);
        }
    } else {
        c.args(["-bsf:v", &format!("{fmt}_metadata=aud=insert")]);
    }
    // Large AMF IDRs used to exceed the 512 KiB datagram limit and stall
    // the reliable control stream. Keep 2.4 frames of VBV at 60 Hz.
    let vbv_ms = if dxgi && encoder == "hevc_amf" {
        40
    } else {
        160
    };
    let bitrate = format!("{rate}M");
    c.args([
        "-bf",
        "0",
        "-g",
        if cfg!(any(windows, target_os = "macos")) {
            "30"
        } else {
            "60"
        },
        "-b:v",
        &bitrate,
        "-maxrate",
        &bitrate,
        "-bufsize",
        &format!("{}k", rate as u32 * vbv_ms),
        "-flush_packets",
        "1",
    ]);
    if sized {
        c.args(["-loglevel", "quiet", "-f", "tee",
            "[f=framecrc:flush_packets=1:onfail=abort]pipe:2|[f=hevc:flush_packets=1:onfail=abort]pipe:1"])
            .stderr(Stdio::piped());
    } else {
        c.args(["-f", fmt, "pipe:1"]);
    }
    let p = c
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
            high_refresh: false,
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
        fn dl_capture_main(w: i32, h: i32, hevc: i32, rate: i32, fps: i32) -> i32;
    }
    let v = std::env::args()
        .skip(2)
        .map(|arg| arg.parse::<i32>())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let [w, h, codec, rate, fps] = v[..] else {
        anyhow::bail!("无效采集参数")
    };
    ensure!(
        (2..=3840).contains(&w)
            && (2..=3840).contains(&h)
            && (8..=160).contains(&rate)
            && matches!(fps, 60 | 120),
        "无效采集尺寸或码率"
    );
    ensure!(
        unsafe { dl_capture_main(w, h, codec, rate, fps) } == 0,
        "系统采集异常"
    );
    Ok(())
}

#[cfg(native_amf)]
pub(crate) fn amf_entry() -> Result<()> {
    extern "C" {
        fn dl_amf_capture(w: u32, h: u32, rate: u32, cpu: i32, reader_paces: i32) -> i32;
    }
    let mut args = std::env::args().skip(2);
    let mut number =
        || -> Result<u32> { Ok(args.next().context("missing capture argument")?.parse()?) };
    let (w, h, rate) = (number()?, number()?, number()?);
    let cpu = std::env::args().nth(1).as_deref() == Some("--capture-cpu");
    let reader_paces = cpu && args.next().as_deref() == Some("--pace-reader");
    let max_rate = if cpu { u32::from(crate::link::CPU_LAN_MAX) } else { 160 };
    ensure!(
        (2..=8192).contains(&w)
            && (2..=8192).contains(&h)
            && (w | h) & 1 == 0
            && (8..=max_rate).contains(&rate),
        "invalid AMF mode"
    );
    ensure!(
        unsafe { dl_amf_capture(w, h, rate, cpu as i32, reader_paces as i32) } == 0,
        "AMF capture unavailable"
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

#[cfg(windows)]
#[test]
#[ignore = "captures the interactive Windows display, discards all video"]
fn windows_dxgi_capture() -> Result<()> {
    super::platform::init()?;
    let size = super::platform::size();
    let mut passed = false;
    for name in ["hevc_amf_dxgi", "libx264_dxgi"] {
        let mut p = start(size, name, 75, false, false)?;
        let mut count = 0;
        let mut keys = 0;
        let mut parser = crate::video::Parser::default();
        let mut start_time = Instant::now();
        let result = receive(
            p.0.stdout.take().unwrap(),
            name.starts_with("hevc"),
            size,
            false,
            |f| {
                if f.m.key {
                    keys += 1;
                    parser = Default::default();
                }
                if parser.parse(&f).is_err() {
                    return false;
                }
                count += 1;
                if count == 30 {
                    start_time = Instant::now();
                }
                count < 210
            },
        );
        let ok = result.is_ok() && count == 210 && keys >= 3;
        eprintln!(
            "probe {name} {size:?} count={count} keys={keys} valid={ok} fps={:.1}",
            (count - 30) as f64 / start_time.elapsed().as_secs_f64()
        );
        passed |= ok;
    }
    ensure!(passed, "no usable DXGI path");
    Ok(())
}

// The tee muxer emits framecrc metadata first, then writes exactly that
// access unit to stdout. Do not read ahead into the next frame to find AUD.
#[cfg(any(windows, test))]
pub(super) fn sized_hevc(
    lengths: impl Read,
    mut data: impl Read,
    (w, h): (u16, u16),
    mut send: impl FnMut(Frame) -> bool,
) -> Result<()> {
    use std::io::{BufRead, BufReader};
    let mut meta = BufReader::new(lengths);
    let mut line = String::new();
    loop {
        line.clear();
        if (&mut meta).take(2048).read_line(&mut line)? == 0 {
            return Ok(());
        }
        ensure!(line.ends_with('\n'), "truncated packet metadata");
        if line.starts_with('#') {
            continue;
        }
        let mut cols = line.split(',').map(str::trim);
        ensure!(cols.next() == Some("0"), "unexpected packet stream");
        let n = cols
            .nth(3)
            .context("missing packet length")?
            .parse::<usize>()?;
        ensure!((6..=MAX_FRAME).contains(&n), "invalid HEVC packet size");
        let mut bytes = vec![0; n];
        data.read_exact(&mut bytes)?;
        let key = memchr::memmem::find_iter(&bytes, &[0, 0, 1])
            .filter_map(|at| bytes.get(at + 3))
            .map(|b| (b >> 1) & 63)
            .find(|k| *k <= 31)
            .context("missing HEVC picture")?;
        if !send(unit(bytes, w, h, (16..=21).contains(&key), true)) {
            return Ok(());
        }
    }
}

#[test]
fn sized_hevc_delivers_last_picture_and_rejects_bad_metadata() {
    let mut ids = vec![];
    let data = [0, 0, 1, 38, 1, 128, 0, 0, 1, 2, 1, 128];
    let info = b"#tb 0: 1/60\n0,0,0,1,6,0x0\r\n0,1,1,1,6,0x0,F=0x0\n";
    sized_hevc(&info[..], &data[..], (2, 2), |f| {
        ids.push(f.m.key);
        true
    })
    .unwrap();
    assert_eq!(ids, [true, false]);
    for bad in [
        "0,0,0,1,90000000,0x0\n",
        "0,0,0,1,13,0x0\n",
        "0,0,0,1,6",
        "error\n",
    ] {
        assert!(sized_hevc(bad.as_bytes(), &data[..], (2, 2), |_| true).is_err());
    }
}

// DXGI delivers frames in batches on the RDP desktop. Track the capture
// clock rather than accumulating scheduler wake-up error. Start with zero
// delay and only spend one frame of typical slack when jitter is observed.
#[cfg(any(windows, test))]
#[derive(Default)]
pub(super) struct SendClock {
    next: Option<Instant>,
    late: i64,
    phase: [i32; 32],
    count: usize,
}

#[cfg(any(windows, test))]
impl SendClock {
    pub(super) fn deadline(&mut self, at: Instant) -> Instant {
        use std::time::Duration;
        let period = Duration::from_nanos(16_666_667);
        let base = self.next.unwrap_or(at);
        let skew = at.saturating_duration_since(base).as_micros() as i64
            - base.saturating_duration_since(at).as_micros() as i64;
        if (skew - self.late).abs() > 65_000 {
            self.count = 0;
            self.late = 0;
            self.next = Some(at + period);
            return at;
        }
        self.next = Some(base + period);
        self.phase[self.count % 32] = skew as i32;
        self.count += 1;
        let mut samples = self.phase;
        let a = &mut samples[..self.count.min(32)];
        a.sort_unstable();
        let median = a[a.len() / 2] as i64;
        let high = a[a.len() - 1] as i64;
        let target = high.min(median + 16_000);
        self.late += (target - self.late).clamp(-300, 250);
        self.late = self.late.max(skew.min(median + 16_000));
        at + Duration::from_micros((self.late - skew).clamp(0, 24_000) as u64)
    }
}
#[test]
fn smooth_batched_output_with_bounded_delay() {
    use std::time::Duration;
    let mut clock = SendClock::default();
    let origin = Instant::now();
    let mut last = origin;
    for i in 0..300 {
        let jitter = [0, 11000, 4000, 9000, 1000][i % 5];
        let at = origin + Duration::from_micros((i * 16667 + jitter) as u64);
        let due = clock.deadline(at);
        assert!(due >= at && due - at <= Duration::from_millis(24));
        if i > 40 {
            assert!(due - last < Duration::from_micros(17000));
        }
        last = due;
    }
    let after = last + Duration::from_millis(200);
    assert_eq!(clock.deadline(after), after);
}
