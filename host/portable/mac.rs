//! Quartz events use display points. AVFoundation frames use backing pixels.
use super::{keys::KEYS, objc::*};
use anyhow::{ensure, Result};
use std::{
    cell::Cell,
    path::PathBuf,
    time::{Duration, Instant},
};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(id: u32) -> Rect;
    fn CGDisplayCopyDisplayMode(id: u32) -> Id;
    fn CGDisplayModeGetRefreshRate(mode: Id) -> f64;
    fn CGDisplayModeGetPixelWidth(mode: Id) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: Id) -> usize;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGEventCreateKeyboardEvent(source: Id, key: u16, down: bool) -> Id;
    fn CGEventCreateMouseEvent(source: Id, kind: u32, p: Point, button: u32) -> Id;
    fn CGEventCreateScrollWheelEvent2(
        source: Id,
        unit: u32,
        count: u32,
        y: i32,
        x: i32,
        z: i32,
    ) -> Id;
    fn CGEventSetFlags(event: Id, flags: u64);
    fn CGEventSetIntegerValueField(event: Id, field: u32, value: i64);
    fn CGEventSetLocation(event: Id, point: Point);
    fn CGEventPost(tap: u32, event: Id);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: Id;
    fn CFRunLoopRunInMode(mode: Id, seconds: f64, return_after_source: u8) -> i32;
}

// 共享进程没有 AppKit 窗口。不能让主线程长期阻塞在 accept 上，
// 否则系统切换虚拟屏后，下一次连接仍可能读到已移除的显示器。
// 授权检查在启动线程完成，监听和会话 I/O 全部在工作线程上。
pub fn with_display_events(serve: impl FnOnce() -> Result<()> + Send + 'static) -> Result<()> {
    let worker = std::thread::Builder::new()
        .name("desklink-listen".into())
        .spawn(serve)?;
    while !worker.is_finished() {
        let _pool = Pool::new();
        // 没有事件源时 RunLoop 会马上返回。留出空闲时间，避免忙等。
        if unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, 0) } == 1 {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("桌面监听线程异常退出"))?
}
// 只检查当前应用签名已有的权限，不发起系统授权、不启动共享。
pub fn preflight() -> (bool, bool) {
    unsafe {
        (
            CGPreflightScreenCaptureAccess(),
            CGPreflightPostEventAccess(),
        )
    }
}
pub fn init() -> Result<()> {
    let (screen, input) = preflight();
    unsafe {
        ensure!(
            screen || CGRequestScreenCaptureAccess(),
            "请允许屏幕录制并重启主机端"
        );
        ensure!(
            input || CGRequestPostEventAccess(),
            "请允许辅助功能并重启主机端"
        );
    }
    Ok(())
}
pub fn supports_high_refresh() -> bool {
    unsafe {
        let mode = Owned(CGDisplayCopyDisplayMode(CGMainDisplayID()));
        if mode.0 == 0 {
            return false;
        }
        let hz = CGDisplayModeGetRefreshRate(mode.0);
        // ProMotion can report zero for a variable refresh mode.
        hz == 0. || hz >= 119.
    }
}
pub fn size() -> (u16, u16) {
    // 只在显示器重配置的空档重读。正常连接没有额外等待，
    // 也不复用上次的分辨率或将无屏状态伪装成有效画面。
    for delay in [0, 80, 160, 320, 640] {
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        let display = unsafe { CGMainDisplayID() };
        let mode = Owned(unsafe { CGDisplayCopyDisplayMode(display) });
        if mode.0 == 0 {
            eprintln!("capture_display unavailable id={display} delay_ms={delay}");
            continue;
        }
        let w = unsafe { CGDisplayModeGetPixelWidth(mode.0) };
        let h = unsafe { CGDisplayModeGetPixelHeight(mode.0) };
        if w < 2 || h < 2 || unsafe { CGMainDisplayID() } != display {
            continue;
        }
        if delay > 0 || std::env::var_os("DESKLINK_CAPTURE_METRICS").is_some() {
            eprintln!("capture_display id={display} size={w}x{h} delay_ms={delay}");
        }
        let scale = (3840. / w.max(h) as f64).min(1.);
        return (
            ((w as f64 * scale) as u16) & !1,
            ((h as f64 * scale) as u16) & !1,
        );
    }
    (0, 0)
}
pub fn encoders(hevc: bool) -> Vec<&'static str> {
    let mut v = vec![];
    if hevc {
        v.push("hevc_sck");
    }
    v.extend(["h264_sck", "h264_videotoolbox", "libx264"]);
    v
}
thread_local! {
    static FLAGS:Cell<u64>=const{Cell::new(0)};
    static DRAG:Cell<u32>=const{Cell::new(0)};
    static CLICKS:Cell<crate::clicks::Clicks>=Cell::default();
}
pub fn modifiers() -> u8 {
    133
}
fn post(ev: Id) {
    if ev != 0 {
        let _owned = Owned(ev);
        unsafe {
            CGEventSetFlags(ev, FLAGS.get());
            CGEventPost(0, ev);
        }
    }
}
pub fn key(k: u8, down: bool) {
    let (code, mask) = match k {
        37 | 105 => (59, 1 << 18),
        50 | 62 => (56, 1 << 17),
        64 | 108 => (58, 1 << 19),
        133 | 134 => (55, 1 << 20),
        66 => (57, 1 << 16),
        _ => match KEYS.iter().position(|v| *v == k && k != 0) {
            Some(i) => (i as u16, 0),
            None => return,
        },
    };
    FLAGS.set(if down {
        FLAGS.get() | mask
    } else {
        FLAGS.get() & !mask
    });
    unsafe { post(CGEventCreateKeyboardEvent(0, code, down)) }
}
pub fn clear_clicks() {
    CLICKS.set(Default::default());
}
fn location(x: u16, y: u16) -> Point {
    let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    Point {
        x: b.origin.x + x as f64 * (b.size.w - 1.) / 65535.,
        y: b.origin.y + y as f64 * (b.size.h - 1.) / 65535.,
    }
}
pub fn scroll(x: u16, y: u16, dx: i16, dy: i16) {
    if dx == 0 && dy == 0 {
        return;
    }
    clear_clicks();
    post(scroll_event(location(x, y), dx, dy));
}
fn scroll_event(at: Point, dx: i16, dy: i16) -> Id {
    unsafe {
        let event = CGEventCreateScrollWheelEvent2(
            0,
            0,
            2,
            i32::from(dy).clamp(-2048, 2048),
            i32::from(dx).clamp(-2048, 2048),
            0,
        );
        if event != 0 {
            CGEventSetLocation(event, at);
        }
        event
    }
}
fn mouse_event(kind: u32, point: Point, button: u32, clicks: i64) -> Id {
    unsafe {
        let e = CGEventCreateMouseEvent(0, kind, point, button);
        if e != 0 && clicks > 0 {
            CGEventSetIntegerValueField(e, 1, clicks); // kCGMouseEventClickState
        }
        e
    }
}
pub fn mouse(x: u16, y: u16, k: u8, down: bool) {
    let point = location(x, y);
    let mut state = CLICKS.get();
    let interval = if down && (1..=3).contains(&k) {
        Duration::from_secs_f64(invoke!(f64, class("NSEvent"), "doubleClickInterval"))
    } else {
        Duration::ZERO
    };
    let clicks = state.event(k, down, (point.x, point.y), Instant::now(), interval);
    CLICKS.set(state);
    unsafe {
        let drag = DRAG.get();
        let (kind, button) = match k {
            1 => (if down { 1 } else { 2 }, 0),
            3 => (if down { 3 } else { 4 }, 1),
            2 => (if down { 25 } else { 26 }, 2),
            _ => match drag {
                1 => (6, 0),
                3 => (7, 1),
                2 => (27, 2),
                _ => (5, 0),
            },
        };
        if (1..=3).contains(&k) {
            DRAG.set(if down { k as u32 } else { 0 });
        }
        post(mouse_event(kind, point, button, clicks));
        if k >= 4 && down {
            let (v, h) = match k {
                4 => (1, 0),
                5 => (-1, 0),
                6 => (0, 1),
                _ => (0, -1),
            };
            post(CGEventCreateScrollWheelEvent2(0, 1, 2, v, h, 0));
        }
    }
}

#[cfg(test)]
#[test]
fn quartz_pointer_fields_without_posting() {
    extern "C" {
        fn CGEventGetIntegerValueField(event: Id, field: u32) -> i64;
        fn CGEventGetLocation(event: Id) -> Point;
    }
    let p = Point { x: 307., y: 421. };
    unsafe {
        for (kind, count) in [(1, 1), (2, 1), (1, 2), (2, 2), (1, 3), (2, 3)] {
            let event = Owned(mouse_event(kind, p, 0, count));
            assert_ne!(event.0, 0);
            assert_eq!(CGEventGetIntegerValueField(event.0, 1), count);
        }
        let event = Owned(scroll_event(p, -7, 5));
        assert_ne!(event.0, 0);
        assert_eq!(CGEventGetIntegerValueField(event.0, 96), 5);
        assert_eq!(CGEventGetIntegerValueField(event.0, 97), -7);
        let at = CGEventGetLocation(event.0);
        assert_eq!((at.x, at.y), (p.x, p.y));
    }
}
pub fn clip_revision() -> isize {
    let _pool = Pool::new();
    let board = get!(class("NSPasteboard"), "generalPasteboard");
    invoke!(isize, board, "changeCount")
}
pub fn clipboard() -> Option<String> {
    let _pool = Pool::new();
    let board = get!(class("NSPasteboard"), "generalPasteboard");
    let types = get!(board, "types");
    for name in [
        "org.nspasteboard.ConcealedType",
        "org.nspasteboard.TransientType",
        "public.file-url",
    ] {
        if yes!(types, "containsObject:", ns(name)) {
            return None;
        }
    }
    let value = text(get!(board, "stringForType:", ns("public.utf8-plain-text")));
    (!value.is_empty() && value.len() <= crate::wire::MAX_CLIP).then_some(value)
}
pub fn set_clip(t: &str) -> bool {
    let _pool = Pool::new();
    let b = get!(class("NSPasteboard"), "generalPasteboard");
    say!(b, "clearContents");
    yes!(b, "setString:forType:", ns(t), ns("public.utf8-plain-text"))
}
pub fn choose() -> Option<PathBuf> {
    let r = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "POSIX path of (choose file with prompt \"DeskLink · 选择要发送的文件\")",
        ])
        .output()
        .ok()?;
    r.status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&r.stdout).trim_end_matches('\n')))
}
