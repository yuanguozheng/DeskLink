//! Win32 viewer. Decode runs off the message thread, with one latest image.
pub(crate) mod platform;
use crate::{
    portable::video::{ffmpeg, Process},
    session::{hosts, setting, Action, Client, Options, Update},
    video::Frame,
    wire::{be32, Cmd, CLIP},
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    cell::RefCell,
    io::{Read, Write},
    process::Stdio,
    ptr::{null, null_mut},
    sync::{
        mpsc::{Receiver, Sender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    w,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
struct Image {
    w: i32,
    h: i32,
    bytes: Vec<u8>,
}
type Latest = Arc<Mutex<Option<Image>>>;
const PRESENT: u32 = WM_APP + 1;
struct Window {
    tx: Sender<Action>,
    shown: Option<Image>,
    waiting: bool,
}
thread_local! {static WINDOW:RefCell<Option<Window>>=const{RefCell::new(None)};}
fn video_rect(w: i32, h: i32, v: &Image) -> (i32, i32, i32, i32) {
    let f = (w as f64 / v.w as f64).min(h as f64 / v.h as f64);
    let a = (v.w as f64 * f).round() as i32;
    let b = (v.h as f64 * f).round() as i32;
    ((w - a) / 2, (h - b) / 2, a, b)
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DESTROY => {
            PostQuitMessage(0);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut r = RECT::default();
            GetClientRect(hwnd, &mut r);
            WINDOW.with(|cell| {
                if let Some(v) = cell.borrow().as_ref().and_then(|s| s.shown.as_ref()) {
                    let (x, y, w, h) = video_rect(r.right, r.bottom, v);
                    for band in [
                        RECT {
                            left: 0,
                            top: 0,
                            right: r.right,
                            bottom: y,
                        },
                        RECT {
                            left: 0,
                            top: y + h,
                            right: r.right,
                            bottom: r.bottom,
                        },
                        RECT {
                            left: 0,
                            top: 0,
                            right: x,
                            bottom: r.bottom,
                        },
                        RECT {
                            left: x + w,
                            top: 0,
                            right: r.right,
                            bottom: r.bottom,
                        },
                    ] {
                        FillRect(dc, &band, GetStockObject(BLACK_BRUSH) as _);
                    }
                    let bi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: v.w,
                            biHeight: -v.h,
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    StretchDIBits(
                        dc,
                        x,
                        y,
                        w,
                        h,
                        0,
                        0,
                        v.w,
                        v.h,
                        v.bytes.as_ptr().cast(),
                        &bi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                } else {
                    FillRect(dc, &r, GetStockObject(BLACK_BRUSH) as _);
                }
            });
            EndPaint(hwnd, &paint);
            return 0;
        }
        WM_KILLFOCUS | WM_ENTERMENULOOP | WM_CANCELMODE => {
            WINDOW.with(|s| {
                if let Some(v) = s.borrow().as_ref() {
                    let _ = v.tx.send(Action::Cmd(Cmd::Release));
                }
            });
        }
        WM_COMMAND => {
            PostMessageW(hwnd, WM_APP + 2, wp, lp);
            return 0;
        }
        _ => (),
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}
fn decode(frames: Receiver<Frame>, tx: Sender<Action>, latest: Latest, hwnd: usize) -> Result<()> {
    let mut stream = None;
    let mut previous = 0;
    let mut generation = 0;
    let current = Arc::new(std::sync::atomic::AtomicU64::new(0));
    while let Ok(f) = frames.recv() {
        let spec = (f.m.w, f.m.h, f.m.hevc);
        if previous + 1 != f.m.id
            || stream
                .as_ref()
                .is_none_or(|(fmt, _): &(_, Process)| *fmt != spec)
        {
            stream = None;
        }
        previous = f.m.id;
        if stream.is_none() {
            if !f.m.key {
                let _ = tx.send(Action::Cmd(Cmd::Refresh));
                continue;
            }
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
                    let mut guard = slot.lock().unwrap();
                    if generation != active.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    let old = guard.replace(Image {
                        w: w as i32,
                        h: h as i32,
                        bytes: pixels,
                    });
                    drop(guard);
                    if old.is_none() {
                        unsafe {
                            PostMessageW(hwnd as HWND, PRESENT, 0, 0);
                        }
                    }
                    pixels = old
                        .map(|f| f.bytes)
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
unsafe fn window() -> Result<HWND> {
    let name = w!("DeskLinkWindow");
    let instance = GetModuleHandleW(null());
    let cls = WNDCLASSW {
        hInstance: instance,
        lpszClassName: name,
        lpfnWndProc: Some(proc),
        style: CS_HREDRAW | CS_VREDRAW,
        hCursor: LoadCursorW(null_mut(), IDC_ARROW),
        ..Default::default()
    };
    ensure!(RegisterClassW(&cls) != 0, "窗口类注册失败");
    let menu = CreateMenu();
    for (label, items) in [
        (
            "连接",
            &[(1, "自动 UDP"), (2, "固定 TCP"), (3, "刷新关键帧")][..],
        ),
        (
            "视频",
            &[(4, "H.265"), (5, "H.264"), (6, "横屏"), (7, "竖屏")][..],
        ),
        (
            "传输",
            &[
                (8, "同步剪贴板开关"),
                (9, "发送文件…"),
                (10, "接收文件…"),
                (11, "取消传输"),
            ][..],
        ),
    ] {
        let group = CreatePopupMenu();
        for (id, title) in items {
            AppendMenuW(group, MF_STRING, *id, wide(title).as_ptr());
        }
        AppendMenuW(menu, MF_POPUP, group as usize, wide(label).as_ptr());
    }
    let h = CreateWindowExW(
        0,
        name,
        w!("DeskLink"),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        1120,
        700,
        null_mut(),
        menu,
        instance,
        null(),
    );
    ensure!(!h.is_null(), "无法创建窗口");
    Ok(h)
}
fn input(hwnd: HWND, m: &MSG) -> bool {
    WINDOW.with(|cell| {
        let state = cell.borrow();
        let Some(state) = state.as_ref() else {
            return false;
        };
        if state.waiting {
            return false;
        }
        let send = |c| {
            let _ = state.tx.send(Action::Cmd(c));
        };
        match m.message {
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                if m.message == WM_SYSKEYDOWN && m.wParam == 0x73 {
                    return false;
                }
                if let Some(k) =
                    platform::evdev(((m.lParam >> 16) & 255) as u16, m.lParam & (1 << 24) != 0)
                {
                    send(Cmd::Key(k, matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN)));
                    return true;
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP
            | WM_MBUTTONDOWN | WM_MBUTTONUP | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let Some(img) = state.shown.as_ref() else {
                    return false;
                };
                let mut pt = POINT {
                    x: m.lParam as i16 as i32,
                    y: (m.lParam >> 16) as i16 as i32,
                };
                let mut r = RECT::default();
                unsafe {
                    GetClientRect(hwnd, &mut r);
                    if matches!(m.message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) {
                        ScreenToClient(hwnd, &mut pt);
                    }
                }
                let (x, y, w, h) = video_rect(r.right, r.bottom, img);
                if w < 2 || h < 2 {
                    return true;
                }
                let positive = (m.wParam >> 16) as i16 > 0;
                let (k, b) = match m.message {
                    WM_LBUTTONDOWN => (1, true),
                    WM_LBUTTONUP => (1, false),
                    WM_RBUTTONDOWN => (3, true),
                    WM_RBUTTONUP => (3, false),
                    WM_MBUTTONDOWN => (2, true),
                    WM_MBUTTONUP => (2, false),
                    WM_MOUSEWHEEL => (if positive { 4 } else { 5 }, true),
                    WM_MOUSEHWHEEL => (if positive { 7 } else { 6 }, true),
                    _ => (0, false),
                };
                if b && (pt.x < x || pt.y < y || pt.x >= x + w || pt.y >= y + h) {
                    return true;
                }
                if (1..=3).contains(&k) {
                    unsafe {
                        if b {
                            SetCapture(hwnd);
                        } else {
                            ReleaseCapture();
                        }
                    }
                }
                let pos = |n: i32, limit: i32| {
                    ((n.clamp(0, limit - 1) as i64 * 65535) / (limit - 1) as i64) as u16
                };
                send(Cmd::Mouse(pos(pt.x - x, w), pos(pt.y - y, h), k, b));
                return true;
            }
            _ => (),
        }
        false
    })
}
pub fn run(mut o: Options) -> Result<()> {
    platform::init()?;
    if !o.direct {
        eprintln!(
            "DeskLink · 输入 IP 或主机名（可带端口），输入 /share 共享本机\n默认 {}",
            o.addr.trim()
        );
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        if s.trim() == "/share" {
            return crate::portable::serve(crate::direct::PORT, true);
        }
        if !s.trim().is_empty() {
            o.addr = s.trim().to_owned();
        }
    }
    hosts(&o.addr)?;
    // Give the decoder ordinary full frames; it has no Metal row restoration.
    o.scroll = false;
    let probe = setting("UI_PROBE").parse::<usize>().unwrap_or(0);
    let mut sync = o.sync && probe == 0;
    o.sync = sync;
    let hwnd = unsafe { window()? };
    let client = Client::open(o);
    let tx = client.tx;
    let latest: Latest = Default::default();
    let (a, b, h) = (tx.clone(), latest.clone(), hwnd as usize);
    let (fault, errors) = std::sync::mpsc::channel();
    thread::spawn(move || {
        if let Err(e) = decode(client.frames, a, b, h) {
            let _ = fault.send(e);
        }
    });
    WINDOW.with(|s| {
        *s.borrow_mut() = Some(Window {
            tx: tx.clone(),
            shown: None,
            waiting: false,
        })
    });
    let mut count = 0;
    let mut mode = String::new();
    let mut last = Instant::now();
    let mut clipboard = if sync { platform::clipboard() } else { None };
    let mut seq = 0u32;
    let mut waiting = false;
    let cmd = |c| {
        let _ = tx.send(Action::Cmd(c));
    };
    let title = |s: &str| unsafe {
        SetWindowTextW(hwnd, wide(&format!("DeskLink · {s}")).as_ptr());
    };
    let mut m = MSG::default();
    unsafe {
        SetTimer(hwnd, 1, 50, None);
    }
    while unsafe { GetMessageW(&mut m, null_mut(), 0, 0) } > 0 {
        if let Ok(err) = errors.try_recv() {
            cmd(Cmd::Quit);
            return Err(err);
        }
        while let Ok(update) = client.updates.try_recv() {
            match update {
                Update::Info(s) | Update::FilesDone(s) => {
                    eprintln!("{s}");
                    title(&s);
                }
                Update::Mode(c, n, udp) => {
                    mode = format!("{c} · {} · {n} Mbps", if udp { "UDP" } else { "TCP" });
                    title(&mode);
                    eprintln!("mode {mode}");
                }
                Update::Closed(s) => {
                    if !s.is_empty() {
                        bail!("{s}");
                    }
                    return Ok(());
                }
                Update::Pair(text, reply) => {
                    let msg = wide(&text);
                    let _ = reply.send(
                        unsafe {
                            MessageBoxW(
                                hwnd,
                                msg.as_ptr(),
                                w!("DeskLink"),
                                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                            )
                        } == IDYES,
                    );
                }
                Update::Busy(_, peer, reply) => {
                    let msg = wide(&format!("桌面正在由 {peer} 使用，断开旧连接并接管？"));
                    let take = unsafe {
                        MessageBoxW(
                            hwnd,
                            msg.as_ptr(),
                            w!("DeskLink"),
                            MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                        )
                    } == IDYES;
                    let _ = reply.send(take);
                }
                Update::Recovering(v) => {
                    waiting = v;
                    seq = 0;
                    clipboard = if sync { platform::clipboard() } else { None };
                    WINDOW.with(|s| s.borrow_mut().as_mut().unwrap().waiting = v);
                    title(if v {
                        "正在重连，输入已暂停"
                    } else {
                        &mode
                    });
                }
                Update::Clipboard(auto, b) => {
                    let data = if auto {
                        if !sync
                            || b.len() < 5
                            || be32(&b) != seq
                            || platform::clipboard() != clipboard
                        {
                            continue;
                        }
                        &b[4..]
                    } else {
                        &b[..]
                    };
                    if data.first() == Some(&b'T') {
                        if let Ok(t) = std::str::from_utf8(&data[1..]) {
                            if platform::set_clip(t) {
                                clipboard = Some(t.to_owned());
                            }
                        }
                    }
                }
                Update::Sound(_) | Update::VideoActivity(..) => (),
            }
        }
        if sync && !waiting && last.elapsed() > Duration::from_millis(180) {
            last = Instant::now();
            let new = platform::clipboard();
            if new != clipboard {
                if let Some(t) = &new {
                    seq = seq.wrapping_add(1);
                    let mut data = seq.to_be_bytes().to_vec();
                    data.push(b'T');
                    data.extend(t.as_bytes());
                    let _ = tx.send(Action::Data(CLIP, data));
                }
                clipboard = new;
            }
        }
        if m.message == PRESENT {
            if let Some(image) = latest.lock().unwrap().take() {
                WINDOW.with(|s| s.borrow_mut().as_mut().unwrap().shown = Some(image));
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
                count += 1;
                if probe > 0 && count >= probe {
                    println!("ui submitted={count}");
                    break;
                }
            }
        } else if m.message == WM_APP + 2 && !waiting {
            match m.wParam {
                1 | 2 => cmd(Cmd::Auto(m.wParam == 1)),
                3 => cmd(Cmd::Refresh),
                4 | 5 => cmd(Cmd::Codec(
                    if m.wParam == 4 { "hevc" } else { "fast" }.into(),
                )),
                6 | 7 => cmd(Cmd::Rotate(
                    if m.wParam == 6 {
                        "landscape"
                    } else {
                        "portrait"
                    }
                    .into(),
                )),
                8 => {
                    sync = !sync;
                    seq = 0;
                    clipboard = if sync { platform::clipboard() } else { None };
                    cmd(Cmd::Sync(sync));
                    title(if sync {
                        "剪贴板同步已开"
                    } else {
                        "剪贴板同步已关"
                    });
                }
                9 => {
                    if let Some(path) = platform::choose() {
                        let _ = tx.send(Action::Files(Some(vec![path])));
                    }
                }
                10 => {
                    let _ = tx.send(Action::Files(None));
                }
                11 => {
                    let _ = tx.send(Action::Cancel);
                }
                _ => (),
            }
        } else if !input(hwnd, &m) {
            unsafe {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    cmd(Cmd::Release);
    cmd(Cmd::Quit);
    let _ = client.updates.recv_timeout(Duration::from_millis(300));
    Ok(())
}
