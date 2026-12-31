//! Win32 desktop input and plain text clipboard for both roles.
use anyhow::{ensure, Result};
use std::{path::PathBuf, ptr::null_mut};
use windows_sys::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{DataExchange::*, Memory::*},
    UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

// 服务线程可能先于虚拟主屏创建，必须在本次采集会话中重新确定 DPI 上下文。
pub struct CaptureDpi(DPI_AWARENESS_CONTEXT);
impl CaptureDpi {
    pub fn enter() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}
impl Drop for CaptureDpi {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}
fn display_mode() -> Option<windows_sys::Win32::Graphics::Gdi::DEVMODEW> {
    use windows_sys::Win32::Graphics::Gdi::*;
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe { EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) };
    (ok != 0 && mode.dmPelsWidth > 1 && mode.dmPelsHeight > 1).then_some(mode)
}
pub fn size() -> (u16, u16) {
    if let Some(mode) = display_mode() {
        return (
            (mode.dmPelsWidth as u16) & !1,
            (mode.dmPelsHeight as u16) & !1,
        );
    }
    unsafe {
        (
            (GetSystemMetrics(SM_CXSCREEN) as u16) & !1,
            (GetSystemMetrics(SM_CYSCREEN) as u16) & !1,
        )
    }
}
pub fn init() -> Result<()> {
    unsafe {
        SetProcessDPIAware();
    }
    ensure!(size().0 > 0, "请在已登录的桌面中启动");
    Ok(())
}
// A tall RDP desktop can be native portrait. Only a rotated surface
// needs transformation before its coordinates match the input desktop.
fn single_unrotated_display() -> bool {
    use windows_sys::Win32::Graphics::Gdi::*;
    let Some(mode) = display_mode() else {
        return false;
    };
    unsafe {
        GetSystemMetrics(SM_CMONITORS) == 1
            && mode.dmFields & DM_DISPLAYORIENTATION != 0
            && mode.Anonymous1.Anonymous2.dmDisplayOrientation == DMDO_DEFAULT
    }
}
pub fn encoders(hevc: bool) -> Vec<&'static str> {
    let mut v = vec![];
    if single_unrotated_display() {
        if hevc {
            v.extend([
                #[cfg(native_amf)]
                "hevc_amf_native_dxgi",
                "hevc_nvenc_dxgi",
                "hevc_amf_sized_dxgi",
                "hevc_amf_dxgi",
                "hevc_qsv_dxgi",
            ]);
        }
        v.extend([
            "h264_nvenc_dxgi",
            "h264_qsv_dxgi",
            "h264_amf_dxgi",
            #[cfg(native_amf)]
            "h264_x264_native_dxgi",
            "libx264_dxgi",
        ]);
    }
    if hevc {
        v.extend(["hevc_nvenc", "hevc_qsv", "hevc_amf"]);
    }
    v.extend(["h264_nvenc", "h264_qsv", "h264_amf", "libx264"]);
    if let Ok(preferred) = std::env::var("DESKLINK_ENCODER") {
        if let Some(i) = v.iter().position(|s| *s == preferred) {
            v.drain(..i);
        }
    }
    v
}
pub fn modifiers() -> u8 {
    37
}
// Most evdev codes below 89 follow PC set 1. Extended scan codes need E0.
const EXTENDED: &[(u8, u16)] = &[
    (104, 0x1c),
    (105, 0x1d),
    (106, 0x35),
    (107, 0x37),
    (108, 0x38),
    (110, 0x47),
    (111, 0x48),
    (112, 0x49),
    (113, 0x4b),
    (114, 0x4d),
    (115, 0x4f),
    (116, 0x50),
    (117, 0x51),
    (118, 0x52),
    (119, 0x53),
    (133, 0x5b),
    (134, 0x5c),
    (135, 0x5d),
];
pub fn evdev(code: u16, ext: bool) -> Option<u8> {
    if ext {
        EXTENDED.iter().find(|(_, v)| *v == code).map(|(k, _)| *k)
    } else if (1..=88).contains(&code) {
        Some(code as u8 + 8)
    } else {
        None
    }
}
pub fn key(k: u8, down: bool) {
    let (scan, extra) = if let Some((_, scan)) = EXTENDED.iter().find(|(a, _)| *a == k) {
        (*scan, KEYEVENTF_EXTENDEDKEY)
    } else if (9..=96).contains(&k) {
        ((k - 8) as u16, 0)
    } else {
        return;
    };
    let key = KEYBDINPUT {
        wScan: scan,
        dwFlags: KEYEVENTF_SCANCODE | extra | if down { 0 } else { KEYEVENTF_KEYUP },
        ..Default::default()
    };
    let item = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: key },
    };
    unsafe {
        windows_sys::Win32::Foundation::SetLastError(0);
        let sent = SendInput(1, &item, size_of::<INPUT>() as i32);
        let error = windows_sys::Win32::Foundation::GetLastError();
        crate::service::input_result(sent, error);
    }
}
pub fn mouse(x: u16, y: u16, k: u8, down: bool) {
    let mut mi = MOUSEINPUT {
        dx: x as i32,
        dy: y as i32,
        dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
        ..Default::default()
    };
    mi.dwFlags |= match k {
        1 => {
            if down {
                MOUSEEVENTF_LEFTDOWN
            } else {
                MOUSEEVENTF_LEFTUP
            }
        }
        2 => {
            if down {
                MOUSEEVENTF_MIDDLEDOWN
            } else {
                MOUSEEVENTF_MIDDLEUP
            }
        }
        3 => {
            if down {
                MOUSEEVENTF_RIGHTDOWN
            } else {
                MOUSEEVENTF_RIGHTUP
            }
        }
        4..=7 if down => {
            mi.mouseData = if k == 4 || k == 7 {
                120
            } else {
                (-120i32) as u32
            };
            if k <= 5 {
                MOUSEEVENTF_WHEEL
            } else {
                MOUSEEVENTF_HWHEEL
            }
        }
        _ => 0,
    };
    let item = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    };
    unsafe {
        windows_sys::Win32::Foundation::SetLastError(0);
        let sent = SendInput(1, &item, size_of::<INPUT>() as i32);
        let error = windows_sys::Win32::Foundation::GetLastError();
        crate::service::input_result(sent, error);
    }
}
const UNICODE: u32 = 13;
pub fn clipboard() -> Option<String> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(UNICODE);
        let mut result = None;
        if !h.is_null() {
            let n = GlobalSize(h) / 2;
            let p = GlobalLock(h).cast::<u16>();
            if !p.is_null() {
                if n <= crate::wire::MAX_CLIP {
                    let s = std::slice::from_raw_parts(p, n);
                    let s = &s[..s.iter().position(|v| *v == 0).unwrap_or(n)];
                    if let Ok(t) = String::from_utf16(s) {
                        if !t.is_empty() && t.len() <= crate::wire::MAX_CLIP {
                            result = Some(t);
                        }
                    }
                }
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        result
    }
}
pub fn set_clip(text: &str) -> bool {
    let b: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let owner = CreateWindowExW(
            0,
            windows_sys::w!("STATIC"),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            std::ptr::null(),
        );
        if owner.is_null() {
            return false;
        }
        let mut done = false;
        if OpenClipboard(owner) != 0 {
            let h = GlobalAlloc(GMEM_MOVEABLE, b.len() * 2);
            if !h.is_null() {
                let p = GlobalLock(h).cast::<u16>();
                if !p.is_null() {
                    std::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len());
                    GlobalUnlock(h);
                    done = EmptyClipboard() != 0 && !SetClipboardData(UNICODE, h).is_null();
                }
                if !done {
                    GlobalFree(h);
                }
            }
            CloseClipboard();
        }
        DestroyWindow(owner);
        done
    }
}
pub fn choose() -> Option<PathBuf> {
    let mut buf = vec![0u16; 32768];
    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: buf.as_mut_ptr(),
        nMaxFile: buf.len() as u32,
        Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return None;
    }
    String::from_utf16(&buf[..buf.iter().position(|x| *x == 0)?])
        .ok()
        .map(PathBuf::from)
}
