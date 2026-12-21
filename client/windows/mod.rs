//! Win32 viewer. Decode runs off the message thread, with one latest image.
mod chooser;
pub(crate) mod drag;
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
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP},
            WindowsAndMessaging::*,
        },
    },
};

pub(crate) fn show_error(error: &anyhow::Error) {
    if !setting("UI_PROBE").is_empty() {
        return;
    }
    unsafe {
        MessageBoxW(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow(),
            wide(&format!("{error:#}")).as_ptr(),
            w!("DeskLink · 连接未完成"),
            MB_OK | MB_ICONERROR,
        );
    }
}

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
    latest: Latest,
    presented: usize,
    notice: Option<(Vec<u16>, Instant)>,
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
// WM_DROPFILES 的点在客户区内。与键鼠共用 video_rect，排除黑边。
unsafe fn drop_files(hwnd: HWND, drop: HDROP) -> Result<()> {
    let mut mouse = POINT::default();
    ensure!(
        DragQueryPoint(drop, &mut mouse) != 0,
        "请拖到远程桌面画面内"
    );
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    let (tx, xy) = WINDOW.with(|slot| -> Result<_> {
        let slot = slot.borrow();
        let state = slot.as_ref().context("桌面尚未连接")?;
        ensure!(!state.waiting, "正在重连，请稍后再试");
        let image = state.shown.as_ref().context("请等待首帧")?;
        let (left, top, w, h) = video_rect(rect.right, rect.bottom, image);
        let (x, y) = (mouse.x - left, mouse.y - top);
        ensure!(
            (0..w).contains(&x) && (0..h).contains(&y),
            "请拖到远程桌面画面内"
        );
        let norm = |p: i32, size: i32| (p as f64 * 65535.0 / size as f64).round() as u16;
        Ok((state.tx.clone(), [norm(x, w), norm(y, h)]))
    })?;
    let files = drop_paths(drop)?;
    tx.send(Action::DropFiles(files, xy))
        .map_err(|_| anyhow::anyhow!("连接已结束"))
}
pub(crate) unsafe fn drop_paths(drop: HDROP) -> Result<Vec<std::path::PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
    ensure!((1..=256).contains(&count), "请拖入 1 到 256 个文件或文件夹");
    let mut files = Vec::with_capacity(count as usize);
    for i in 0..count {
        let n = DragQueryFileW(drop, i, null_mut(), 0);
        ensure!((1..=32767).contains(&n), "文件路径无效");
        let mut text = vec![0; n as usize + 1];
        ensure!(
            DragQueryFileW(drop, i, text.as_mut_ptr(), n + 1) == n,
            "无法读取拖入文件"
        );
        let path = PathBuf::from(OsString::from_wide(&text[..n as usize]));
        ensure!(path.is_absolute(), "需要完整的文件路径");
        files.push(path);
    }
    Ok(files)
}
fn notify(hwnd: HWND, text: &str) {
    WINDOW.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.notice = Some((wide(text), Instant::now() + Duration::from_secs(5)));
        }
    });
    unsafe {
        InvalidateRect(hwnd, null(), 0);
    }
}
unsafe fn check(hwnd: HWND, id: u32, on: bool) {
    CheckMenuItem(
        GetMenu(hwnd),
        id,
        MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED },
    );
}
fn orientation(w: i32, h: i32, previous: &str) -> &str {
    if w * 100 > 112 * h {
        "landscape"
    } else if h * 100 > 112 * w {
        "portrait"
    } else {
        previous
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Native menus and resize loops dispatch posted messages themselves.
        // Always drain the latest slot here so the decoder can post again.
        PRESENT => {
            let changed = WINDOW.with(|slot| {
                let mut state = slot.borrow_mut();
                let Some(v) = state.as_mut() else {
                    return false;
                };
                let image = v.latest.lock().unwrap().take();
                if let Some(img) = image {
                    if !v.waiting && IsIconic(hwnd) == 0 {
                        crate::agent::present(
                            img.w as _,
                            img.h as _,
                            img.w as _,
                            img.h as _,
                            || {
                                let mut pixels = img.bytes.clone();
                                Box::new(move || {
                                    for px in pixels.chunks_exact_mut(4) {
                                        px.swap(0, 2);
                                    }
                                    Ok(pixels)
                                })
                            },
                        );
                    }
                    v.presented += 1;
                    v.shown = Some(img);
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
            }
            return 0;
        }
        // Accessibility clients can send input directly to the window rather
        // than posting to the message queue. Queued input is already consumed
        // by the main loop before DispatchMessage.
        WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP | WM_MOUSEMOVE | WM_LBUTTONDOWN
        | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP
        | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            if input(
                hwnd,
                &MSG {
                    hwnd,
                    message: msg,
                    wParam: wp,
                    lParam: lp,
                    ..Default::default()
                },
            ) {
                return 0;
            }
        }
        WM_MOUSEACTIVATE => return MA_ACTIVATE as _,
        WM_DROPFILES => {
            let result = drop_files(hwnd, wp as HDROP);
            DragFinish(wp as HDROP);
            let status = result
                .map(|_| "正在发送文件…".to_owned())
                .unwrap_or_else(|e| e.to_string());
            notify(hwnd, &status);
            return 0;
        }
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
                    if let Some((text, until)) =
                        cell.borrow().as_ref().and_then(|v| v.notice.as_ref())
                    {
                        if *until > Instant::now() {
                            let mut band = RECT {
                                left: 12,
                                top: r.bottom - 55,
                                right: r.right - 12,
                                bottom: r.bottom - 15,
                            };
                            FillRect(dc, &band, GetStockObject(BLACK_BRUSH) as _);
                            SetBkMode(dc, TRANSPARENT as i32);
                            SetTextColor(dc, 0xffffff);
                            let old = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
                            DrawTextW(
                                dc,
                                text.as_ptr(),
                                -1,
                                &mut band,
                                DT_CENTER
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_END_ELLIPSIS
                                    | DT_NOPREFIX,
                            );
                            SelectObject(dc, old);
                        }
                    }
                } else {
                    FillRect(dc, &r, GetSysColorBrush(COLOR_WINDOW));
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, GetSysColor(COLOR_WINDOWTEXT));
                    let old = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
                    DrawTextW(
                        dc,
                        w!("正在连接远程桌面…"),
                        -1,
                        &mut r,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    SelectObject(dc, old);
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
            &[
                (1, "自动 UDP"),
                (2, "固定 TCP"),
                (3, "刷新关键帧"),
                (14, "全屏切换\tCtrl+Alt+Enter"),
                (15, "新建连接…"),
            ][..],
        ),
        (
            "视频",
            &[
                (4, "H.265"),
                (5, "H.264"),
                (12, "跟随窗口比例"),
                (6, "横屏"),
                (7, "竖屏"),
                (13, "保持主机方向"),
            ][..],
        ),
        (
            "码率上限",
            &[
                (1016, "16 Mbps"),
                (1030, "30 Mbps"),
                (1050, "50 Mbps"),
                (1075, "75 Mbps"),
                (1100, "100 Mbps"),
                (1160, "160 Mbps"),
            ][..],
        ),
        (
            "传输",
            &[
                (8, "自动同步剪贴板"),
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
        1120.min(GetSystemMetrics(SM_CXSCREEN) * 9 / 10),
        700.min(GetSystemMetrics(SM_CYSCREEN) * 9 / 10),
        null_mut(),
        menu,
        instance,
        null(),
    );
    ensure!(!h.is_null(), "无法创建窗口");
    DragAcceptFiles(h, 1);
    Ok(h)
}
fn input(hwnd: HWND, m: &MSG) -> bool {
    WINDOW.with(|cell| {
        let Ok(state) = cell.try_borrow() else {
            return false;
        };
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
struct SavedWindow {
    style: i32,
    placement: WINDOWPLACEMENT,
    menu: HMENU,
}
unsafe fn toggle_fullscreen(hwnd: HWND, saved: &mut Option<SavedWindow>) {
    if let Some(old) = saved.take() {
        SetWindowLongW(hwnd, GWL_STYLE, old.style);
        SetMenu(hwnd, old.menu);
        SetWindowPlacement(hwnd, &old.placement);
        SetWindowPos(
            hwnd,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    } else {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as _,
            ..Default::default()
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as _,
            ..Default::default()
        };
        if GetWindowPlacement(hwnd, &mut placement) == 0
            || GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) == 0
        {
            return;
        }
        let style = GetWindowLongW(hwnd, GWL_STYLE);
        *saved = Some(SavedWindow {
            style,
            placement,
            menu: GetMenu(hwnd),
        });
        let r = info.rcMonitor;
        SetMenu(hwnd, null_mut());
        SetWindowLongW(hwnd, GWL_STYLE, style & !(WS_OVERLAPPEDWINDOW as i32));
        SetWindowPos(
            hwnd,
            null_mut(),
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_FRAMECHANGED | SWP_NOOWNERZORDER,
        );
        notify(hwnd, "按 Ctrl+Alt+Enter 退出全屏");
    }
}
fn fullscreen_key(m: &MSG) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU};
    matches!(m.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        && m.wParam == 13
        && unsafe { GetKeyState(VK_CONTROL as i32) < 0 && GetKeyState(VK_MENU as i32) < 0 }
}

pub fn run(mut o: Options) -> Result<()> {
    platform::init()?;
    if !o.direct && !chooser::choose(&mut o.addr)? {
        return Ok(());
    }
    hosts(&o.addr)?;
    let label = format!("{}{}", crate::agent::label(), crate::agent::target(&o.addr));
    // Give the decoder ordinary full frames; it has no Metal row restoration.
    o.scroll = false;
    let probe = setting("UI_PROBE").parse::<usize>().unwrap_or(0);
    let mut sync = o.sync && probe == 0;
    o.sync = sync;
    let hwnd = unsafe { window()? };
    let mut auto_rotate = o.mode == "auto";
    let mut rotation = if auto_rotate {
        "landscape".to_owned()
    } else {
        o.mode.clone()
    };
    let mut size = (0, 0);
    let mut changed = Instant::now();
    unsafe {
        check(hwnd, 8, sync);
        check(hwnd, if o.tcp { 2 } else { 1 }, true);
        check(hwnd, if o.codec == "hevc" { 4 } else { 5 }, true);
        check(hwnd, 1000 + o.limit as u32, true);
        check(
            hwnd,
            match o.mode.as_str() {
                "auto" => 12,
                "keep" => 13,
                "portrait" => 7,
                _ => 6,
            },
            true,
        );
    }
    let _access = unsafe { Accessible::new(hwnd, &label) };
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
            latest: latest.clone(),
            presented: 0,
            notice: None,
            shown: None,
            waiting: false,
        })
    });
    let mut measured = (0usize, Instant::now());
    let mut fullscreen = None;
    let mut mode = String::new();
    let mut last = Instant::now();
    let mut clipboard = if sync { platform::clipboard() } else { None };
    let mut seq = 0u32;
    let mut waiting = false;
    let cmd = |c| {
        let _ = tx.send(Action::Cmd(c));
    };
    let title = |s: &str| unsafe {
        SetWindowTextW(hwnd, wide(&format!("DeskLink · {label} · {s}")).as_ptr());
    };
    title("正在连接");
    let mut drag = drag::Drag::default();
    let (notice, notices) = std::sync::mpsc::channel::<String>();
    let mut m = MSG::default();
    unsafe {
        SetTimer(hwnd, 1, 50, None);
    }
    while unsafe { GetMessageW(&mut m, null_mut(), 0, 0) } > 0 {
        if let Ok(err) = errors.try_recv() {
            cmd(Cmd::Quit);
            return Err(err);
        }
        while let Ok(s) = notices.try_recv() {
            notify(hwnd, &s);
        }
        while let Ok(update) = client.updates.try_recv() {
            match update {
                Update::Drag(token, names) => drag.offer(token, names),
                Update::FilesDone(s) => notify(hwnd, &s),
                Update::Info(s) if s.starts_with("文件 ") => notify(hwnd, &s),
                Update::Info(s) => {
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
                Update::Password(message, reply) => {
                    let _ = reply.send(chooser::password(&message));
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
                    drag = drag::Drag::default();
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
        if m.message == WM_TIMER {
            if measured.1.elapsed() >= Duration::from_secs(1) {
                let (count, wh) = WINDOW.with(|slot| {
                    let state = slot.borrow();
                    let v = state.as_ref().unwrap();
                    (v.presented, v.shown.as_ref().map(|img| (img.w, img.h)))
                });
                if let Some((w, h)) = wh.filter(|_| !waiting && !mode.is_empty()) {
                    let fps = (count - measured.0) as f64 / measured.1.elapsed().as_secs_f64();
                    title(&format!("{w}×{h} · {fps:.1} fps · {mode}"));
                }
                measured = (count, Instant::now());
            }
            WINDOW.with(|slot| {
                if let Some(v) = slot.borrow_mut().as_mut() {
                    if v.notice
                        .as_ref()
                        .is_some_and(|(_, until)| Instant::now() >= *until)
                    {
                        v.notice = None;
                        unsafe {
                            InvalidateRect(hwnd, null(), 0);
                        }
                    }
                }
            });
            if auto_rotate && !waiting && unsafe { IsIconic(hwnd) } == 0 {
                let mut r = RECT::default();
                unsafe {
                    GetClientRect(hwnd, &mut r);
                }
                if size != (r.right, r.bottom) {
                    size = (r.right, r.bottom);
                    changed = Instant::now();
                } else if changed.elapsed() >= Duration::from_millis(350) {
                    let next = orientation(size.0, size.1, &rotation);
                    if next != rotation {
                        rotation = next.to_owned();
                        cmd(Cmd::Rotate(rotation.clone()));
                    }
                }
            }
        }
        if fullscreen_key(&m) || (m.message == WM_APP + 2 && m.wParam == 14) {
            if m.message == WM_APP + 2 || m.lParam & (1 << 30) == 0 {
                cmd(Cmd::Release);
                unsafe {
                    toggle_fullscreen(hwnd, &mut fullscreen);
                }
            }
            continue;
        }
        if m.message == WM_APP + 2 && m.wParam == 15 {
            if let Err(e) =
                std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn())
            {
                notify(hwnd, &e.to_string());
            }
            continue;
        }
        if m.message == PRESENT {
            unsafe {
                DispatchMessageW(&m);
            }
            let count = WINDOW.with(|slot| slot.borrow().as_ref().unwrap().presented);
            if probe > 0 && count >= probe {
                println!("ui submitted={count}");
                break;
            }
        } else if m.message == WM_APP + 2 && !waiting {
            let choose = |ids: &[u32]| unsafe {
                for &id in ids {
                    check(hwnd, id, id == m.wParam as u32);
                }
            };
            match m.wParam {
                1 | 2 => {
                    choose(&[1, 2]);
                    cmd(Cmd::Auto(m.wParam == 1))
                }
                1008..=1160 => {
                    choose(&[1016, 1030, 1050, 1075, 1100, 1160]);
                    cmd(Cmd::Rate((m.wParam - 1000) as u8));
                }
                3 => cmd(Cmd::Refresh),
                4 | 5 => {
                    choose(&[4, 5]);
                    cmd(Cmd::Codec(
                        if m.wParam == 4 { "hevc" } else { "fast" }.into(),
                    ));
                }
                6 | 7 | 12 | 13 => {
                    choose(&[6, 7, 12, 13]);
                    auto_rotate = m.wParam == 12;
                    if auto_rotate {
                        size = (0, 0);
                        if rotation == "keep" {
                            rotation = orientation(size.0, size.1, "landscape").to_owned();
                            cmd(Cmd::Rotate(rotation.clone()));
                        }
                    } else {
                        rotation = match m.wParam {
                            6 => "landscape",
                            7 => "portrait",
                            _ => "keep",
                        }
                        .into();
                        cmd(Cmd::Rotate(rotation.clone()));
                    }
                }
                8 => {
                    sync = !sync;
                    unsafe {
                        check(hwnd, 8, sync);
                    }
                    seq = 0;
                    clipboard = if sync { platform::clipboard() } else { None };
                    cmd(Cmd::Sync(sync));
                    notify(
                        hwnd,
                        if sync {
                            "剪贴板同步已开"
                        } else {
                            "剪贴板同步已关"
                        },
                    );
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
        } else if !unsafe { drag.handle(hwnd, &m, &tx, &notice) } && !input(hwnd, &m) {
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

// Run on an isolated Win32 desktop (also works under Wine/Xvfb).
#[test]
#[ignore]
fn explorer_drop_coordinates() {
    use windows_sys::Win32::{
        System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND},
        UI::Shell::DROPFILES,
    };
    unsafe {
        let hwnd = window().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        WINDOW.with(|slot| {
            *slot.borrow_mut() = Some(Window {
                tx,
                waiting: false,
                latest: Default::default(),
                presented: 0,
                notice: None,
                shown: Some(Image {
                    w: 16,
                    h: 9,
                    bytes: vec![0; 16 * 9 * 4],
                }),
            })
        });
        // Simulate DispatchMessage inside a system-owned menu/resize loop.
        for _ in 0..2 {
            let latest = WINDOW.with(|slot| slot.borrow().as_ref().unwrap().latest.clone());
            assert!(latest
                .lock()
                .unwrap()
                .replace(Image {
                    w: 16,
                    h: 9,
                    bytes: vec![0; 16 * 9 * 4]
                })
                .is_none());
            SendMessageW(hwnd, PRESENT, 0, 0);
            assert!(latest.lock().unwrap().is_none());
        }
        let mut full = None;
        let original = GetMenu(hwnd);
        toggle_fullscreen(hwnd, &mut full);
        assert!(GetMenu(hwnd).is_null());
        toggle_fullscreen(hwnd, &mut full);
        assert_eq!(GetMenu(hwnd), original);
        assert_eq!(orientation(900, 1000, "landscape"), "landscape");
        assert_eq!(orientation(600, 1000, "landscape"), "portrait");
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect);
        let names = wide("C:\\demo\\示例 1.txt\0C:\\demo\\two.txt\0");
        let size = size_of::<DROPFILES>();
        let drop = GlobalAlloc(GHND, size + names.len() * 2);
        let mem = GlobalLock(drop).cast::<u8>();
        assert!(!mem.is_null());
        mem.cast::<DROPFILES>().write(DROPFILES {
            pFiles: size as u32,
            pt: POINT {
                x: rect.right / 2,
                y: rect.bottom / 2,
            },
            fNC: 0,
            fWide: 1,
        });
        std::ptr::copy_nonoverlapping(names.as_ptr(), mem.add(size).cast(), names.len());
        GlobalUnlock(drop);
        SendMessageW(hwnd, WM_DROPFILES, drop as usize, 0);
        let Action::DropFiles(paths, [x, y]) = rx.try_recv().unwrap() else {
            panic!("missing drop")
        };
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].to_str().unwrap(), "C:\\demo\\示例 1.txt");
        assert!(x.abs_diff(32768) < 160 && y.abs_diff(32768) < 160);
        SendMessageW(hwnd, WM_KEYDOWN, 0x54, 0x14 << 16);
        SendMessageW(hwnd, WM_KEYUP, 0x54, 0x14 << 16);
        assert!(matches!(rx.try_recv(), Ok(Action::Cmd(Cmd::Key(28, true)))));
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::Cmd(Cmd::Key(28, false)))
        ));
        // A remote offer must only take over after crossing the window
        // boundary. Esc cancels locally, without ever requesting bytes.
        let (sender, actions) = std::sync::mpsc::channel();
        let (notices, _) = std::sync::mpsc::channel();
        let mut drag = drag::Drag::default();
        let mut m = MSG {
            message: WM_LBUTTONDOWN,
            ..Default::default()
        };
        assert!(!drag.handle(hwnd, &m, &sender, &notices));
        SetCapture(hwnd);
        drag.offer(12, vec!["目录/".to_string()]);
        m.message = WM_MOUSEMOVE;
        m.pt = POINT { x: 20, y: 20 };
        ClientToScreen(hwnd, &mut m.pt);
        assert!(!drag.handle(hwnd, &m, &sender, &notices));
        assert!(actions.try_recv().is_err());
        m.pt = POINT { x: -5, y: 20 };
        ClientToScreen(hwnd, &mut m.pt);
        assert!(drag.handle(hwnd, &m, &sender, &notices));
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Cmd(Cmd::Key(9, true)))
        ));
        assert!(matches!(
            actions.try_recv(),
            Ok(Action::Cmd(Cmd::Key(9, false)))
        ));
        assert!(matches!(actions.try_recv(), Ok(Action::Cmd(Cmd::Release))));
        m.message = WM_KEYDOWN;
        m.wParam = 27;
        assert!(drag.handle(hwnd, &m, &sender, &notices));
        m.message = WM_LBUTTONUP;
        assert!(!drag.handle(hwnd, &m, &sender, &notices));
        assert!(actions.try_recv().is_err());
        WINDOW.with(|slot| slot.borrow_mut().take());
        DestroyWindow(hwnd);
    }
}

// Annotate the Win32 client area rather than drawing labels into the stream.
struct Accessible;
impl Accessible {
    unsafe fn new(hwnd: HWND, label: &str) -> Option<Self> {
        use ::windows::{
            core::PCWSTR,
            Win32::{System::Com::*, UI::Accessibility::*},
        };
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let guard = Self;
        let props: IAccPropServices =
            CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER).ok()?;
        let h = ::windows::Win32::Foundation::HWND(hwnd);
        let _ = props.SetHwndPropStr(
            h,
            OBJID_CLIENT as u32,
            0,
            PROPID_ACC_NAME,
            PCWSTR(wide(&format!("Remote desktop · {label}")).as_ptr()),
        );
        let _ = props.SetHwndPropStr(
            h,
            OBJID_CLIENT as u32,
            0,
            PROPID_ACC_DESCRIPTION,
            PCWSTR(wide("DeskLink remote desktop. Click inside the video to control it.").as_ptr()),
        );
        Some(guard)
    }
}
impl Drop for Accessible {
    fn drop(&mut self) {
        unsafe {
            ::windows::Win32::System::Com::CoUninitialize();
        }
    }
}
