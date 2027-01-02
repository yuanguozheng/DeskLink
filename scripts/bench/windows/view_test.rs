// SPDX-License-Identifier: GPL-3.0-or-later
//! 回放离线文件或接收 Mac 生成的测试流。
//! 只采样测试窗口，不传输用户输入。
use super::*;
use crate::video::Meta;
use std::sync::mpsc;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

extern "C" {
    fn dl_sample_window(hwnd: HWND, finished: HANDLE, ready: HANDLE, w: u32, h: u32) -> i32;
    fn dl_test_us() -> i64;
}

// 复现晚到画面相对于刷新的时刻，保留所有采样时间戳
// 和实际送入播放器的画面数量。
fn replay_start() -> Instant {
    use windows_sys::Win32::{
        Graphics::Dwm::{DwmGetCompositionTimingInfo, DWM_TIMING_INFO},
        System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
    };
    let warmup = Duration::from_millis(340);
    let requested = setting("VIEW_BLANK_US");
    if requested.is_empty() {
        return Instant::now() + warmup;
    }
    let lead: i64 = requested.parse().expect("expected microseconds to vblank");
    assert!((0..16_667).contains(&lead));
    let mut timing = DWM_TIMING_INFO {
        cbSize: size_of::<DWM_TIMING_INFO>() as u32,
        ..Default::default()
    };
    let (mut freq, mut ticks) = (0, 0);
    unsafe {
        assert_eq!(
            DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut timing),
            0
        );
        assert_ne!(QueryPerformanceFrequency(&mut freq), 0);
        assert_ne!(QueryPerformanceCounter(&mut ticks), 0);
    }
    let now = Instant::now();
    let period = i64::try_from(timing.qpcRefreshPeriod).unwrap();
    let blank = i64::try_from(timing.qpcVBlank).unwrap();
    assert!(freq > 0 && blank > 0 && period > 0);
    assert!((16_550..=16_780).contains(&(period * 1_000_000 / freq)));
    let delay =
        (blank - ticks - (warmup.as_micros() as i64 + lead) * freq / 1_000_000).rem_euclid(period);
    eprintln!("replay_start lead_us={lead}");
    now + warmup + Duration::from_nanos((delay * 1_000_000_000 / freq) as u64)
}

fn fixture() -> Vec<Frame> {
    let path = setting("VIEW_FILE");
    let bytes = std::fs::read(&path).expect("set DESKLINK_VIEW_FILE to a generated .frames file");
    let mut input = bytes.as_slice();
    let mut items = Vec::new();
    while !input.is_empty() {
        let header = crate::wire::be32(input);
        let size = (header & 0x7fff_ffff) as usize;
        assert!(size > 0 && size <= 16_777_216 && size <= input.len() - 4);
        let mut wire = [0; 14];
        wire[..4].copy_from_slice(&(items.len() as u32 + 1).to_be_bytes());
        wire[4..8].copy_from_slice(&(size as u32).to_be_bytes());
        wire[8..10].copy_from_slice(&3840u16.to_be_bytes());
        wire[10..12].copy_from_slice(&2160u16.to_be_bytes());
        wire[12] = (header >> 31) as u8 | if path.ends_with("hevc.frames") { 2 } else { 0 };
        wire[13] = 75;
        items.push(Frame {
            m: Meta::parse(&wire).unwrap(),
            data: input[4..4 + size].to_vec(),
            arrived: Instant::now(),
        });
        input = &input[4 + size..];
    }
    assert!(items[0].m.key);
    items
}

// 只复现相邻画面的到达节奏，不带入另一台机器的绝对时钟。
// 每个编号对应一个时间点，统计仍以本轮实际送帧和窗口采样为准。
fn offsets(path: &str, frames: usize) -> Option<Vec<u64>> {
    if path.is_empty() {
        return None;
    }
    let text = std::fs::read_to_string(path).expect("read arrival offsets");
    let points = text
        .split_ascii_whitespace()
        .map(|s| s.parse().expect("expected microseconds"))
        .collect::<Vec<u64>>();
    assert_eq!(points.len(), frames);
    assert_eq!(points.first(), Some(&0));
    assert!(points.windows(2).all(|p| p[0] <= p[1]));
    assert!(points.last().is_some_and(|&v| v < 225_000_000));
    Some(points)
}

fn feed(tx: mpsc::SyncSender<Frame>, frames: Vec<Frame>, ready: usize) {
    unsafe {
        WaitForSingleObject(ready as HANDLE, 3000);
    }
    // 与实际 Windows 客户端一致，网络回放同样覆盖收帧计时器。
    let _clock = crate::lan::client::Timer::new();
    let addr = setting("VIEW_LAN");
    if !addr.is_empty() {
        let result = crate::session::view_receive::replay(&addr, tx, || unsafe { dl_test_us() });
        result.unwrap();
        return;
    }
    let arrival = offsets(&setting("VIEW_ARRIVAL_US"), frames.len());
    if let Some(points) = &arrival {
        eprintln!("playback_offsets count={}", points.len());
    }
    let epoch = replay_start();
    // 对 60 Hz 输出，60000/1001 帧率每 1,000 帧扫过一个
    // 完整的刷新相位。所有源帧编号都保留。
    let period = match setting("VIEW_RATE").as_str() {
        "" | "60" => 1_000_000_000,
        "59.94" => 1_001_000_000,
        _ => panic!("use 60 or 59.94 for DESKLINK_VIEW_RATE"),
    };
    eprintln!("playback_period numerator={period} denominator=60");
    let limit = setting("VIEW_LIMIT")
        .parse::<usize>()
        .unwrap_or(frames.len());
    let mut events = Vec::with_capacity(frames.len());
    for (i, mut frame) in frames.into_iter().take(limit).enumerate() {
        let t = epoch
            + match &arrival {
                Some(points) => Duration::from_micros(points[i]),
                None => Duration::from_nanos(i as u64 * period / 60),
            };
        loop {
            let left = t.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if left > Duration::from_millis(2) {
                thread::sleep(left - Duration::from_millis(2));
            } else {
                std::hint::spin_loop();
            }
        }
        let n = frame.m.id;
        frame.arrived = Instant::now();
        let actual = unsafe { dl_test_us() };
        let late = frame.arrived.saturating_duration_since(t).as_micros();
        if tx.send(frame).is_err() {
            break;
        }
        events.push((n, actual, late));
    }
    for (n, actual, late) in events {
        eprintln!("feed id={n} qpc_us={actual} late_us={late}");
    }
    thread::sleep(Duration::from_millis(430));
}

#[test]
#[ignore = "requires an idle 3840x2160 Windows test desktop and an offline fixture"]
fn replay() {
    let frames = if setting("VIEW_LAN").is_empty() {
        fixture()
    } else {
        Vec::new()
    };
    let _dpi = platform::CaptureDpi::enter();
    let (tx, actions) = mpsc::channel();
    let (send, receive) = mpsc::sync_channel(5);
    let latest: Latest = Default::default();
    unsafe {
        let hwnd = window().unwrap();
        cursor::smoke();
        eprintln!("cursor_test dpi=96/144/192 ok");
        let canvas = canvas::Canvas::new(hwnd);
        let target = canvas.target();
        WINDOW.with(|s| {
            *s.borrow_mut() = Some(Window {
                tx: tx.clone(),
                latest: latest.clone(),
                canvas,
                presented: 0,
                shown: None,
                notice: None,
                waiting: false,
                pointer: Cell::default(),
                minimized: Cell::default(),
                mac: true,
                scroll_units: Some([3, 3]),
                cursor: Default::default(),
            });
        });
        SetWindowTextW(hwnd, w!("DeskLink · Windows playback benchmark"));
        let mut saved = None;
        toggle_fullscreen(hwnd, &mut saved);
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        eprintln!(
            "fixture w={} h={} frames={} renderer={}",
            rect.right,
            rect.bottom,
            frames.len(),
            setting("WIN_VIDEO")
        );
        // 在 RDP 上只做网络、解码对照。默认仍要求原生 4K 测试桌面。
        if setting("VIEW_SCALED") == "1" {
            assert!((1280..=7680).contains(&rect.right) && (720..=4320).contains(&rect.bottom));
        } else {
            assert_eq!((rect.right, rect.bottom), (3840, 2160));
        }
        let finished = CreateEventW(null(), 1, 0, null()) as usize;
        let ready = CreateEventW(null(), 1, 0, null()) as usize;
        assert!(finished != 0 && ready != 0);
        let parent = hwnd as usize;
        let sampler = thread::spawn(move || {
            dl_sample_window(
                parent as HWND,
                finished as HANDLE,
                ready as HANDLE,
                rect.right as u32,
                rect.bottom as u32,
            )
        });
        let render = thread::spawn(move || {
            let result = decoder::run(receive, tx, latest, parent, target);
            PostMessageW(parent as HWND, WM_CLOSE, 0, 0);
            result
        });
        let feed = thread::spawn(move || feed(send, frames, ready));
        let mut msg = MSG::default();
        SetTimer(hwnd, 1, 100, None);
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER && render.is_finished() {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        SetEvent(finished as HANDLE);
        let observed = sampler.join().unwrap();
        CloseHandle(finished as HANDLE);
        feed.join().unwrap();
        CloseHandle(ready as HANDLE);
        render.join().unwrap().unwrap();
        let window = WINDOW.with(|s| s.borrow_mut().take().unwrap());
        eprintln!(
            "end frames={} decoder={} sampler={observed:#x} refresh={}",
            window.presented,
            window.shown.as_ref().map_or("-", Image::path),
            actions
                .try_iter()
                .filter(|a| matches!(a, Action::Cmd(Cmd::Refresh)))
                .count()
        );
        assert!(window.presented > 0);
        assert!(observed >= 0);
    }
}
