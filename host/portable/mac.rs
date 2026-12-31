//! Quartz events use display points. AVFoundation frames use backing pixels.
use super::{keys::KEYS, objc::*};
use anyhow::{ensure, Result};
use std::{cell::Cell, path::PathBuf};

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
    fn CGEventPost(tap: u32, event: Id);
}
pub fn init() -> Result<()> {
    unsafe {
        ensure!(
            CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess(),
            "请允许屏幕录制并重启主机端"
        );
        ensure!(
            CGPreflightPostEventAccess() || CGRequestPostEventAccess(),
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
    unsafe {
        let mode = Owned(CGDisplayCopyDisplayMode(CGMainDisplayID()));
        if mode.0 == 0 {
            return (0, 0);
        }
        let w = CGDisplayModeGetPixelWidth(mode.0);
        let h = CGDisplayModeGetPixelHeight(mode.0);
        let scale = (3840. / w.max(h) as f64).min(1.);
        (
            ((w as f64 * scale) as u16) & !1,
            ((h as f64 * scale) as u16) & !1,
        )
    }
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
pub fn mouse(x: u16, y: u16, k: u8, down: bool) {
    unsafe {
        let b = CGDisplayBounds(CGMainDisplayID());
        let point = Point {
            x: b.origin.x + x as f64 * (b.size.w - 1.) / 65535.,
            y: b.origin.y + y as f64 * (b.size.h - 1.) / 65535.,
        };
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
        post(CGEventCreateMouseEvent(0, kind, point, button));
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
