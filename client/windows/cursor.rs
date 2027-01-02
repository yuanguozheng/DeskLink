//! 由界面线程维护本地指针，位置立即跟随鼠标。
//! Mac 只在形状改变时更新图像，不控制本地指针位置。
use super::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;

pub(super) struct Local {
    shape: Vec<u8>,
    handle: HCURSOR,
}

impl Default for Local {
    fn default() -> Self {
        Self {
            shape: Vec::new(),
            handle: null_mut(),
        }
    }
}

impl Local {
    pub fn clear(&mut self) {
        self.shape.clear();
        unsafe { self.replace(null_mut()) };
    }

    unsafe fn replace(&mut self, new: HCURSOR) {
        let old = std::mem::replace(&mut self.handle, new);
        if !old.is_null() {
            if GetCursor() == old {
                SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
            }
            DestroyCursor(old);
        }
    }

    pub unsafe fn rescale(&mut self, hwnd: HWND) {
        if !self.shape.is_empty() {
            self.replace(create(&self.shape, GetDpiForWindow(hwnd)));
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.clear();
    }
}

pub(super) fn receive(hwnd: HWND, data: Vec<u8>) {
    WINDOW.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(win) = slot.as_mut().filter(|w| w.mac) else {
            return;
        };
        if data == [0] {
            win.cursor.clear();
        } else {
            win.cursor.shape = data;
            unsafe { win.cursor.rescale(hwnd) };
        }
    });
    // 鼠标静止时，指针也可能从箭头切换为文本光标。
    unsafe { apply(hwnd, true) };
}

pub(super) unsafe fn apply(hwnd: HWND, asynchronous: bool) -> bool {
    let mut point = POINT::default();
    if GetCursorPos(&mut point) == 0 {
        return false;
    }
    if asynchronous {
        let under = WindowFromPoint(point);
        if under != hwnd && IsChild(hwnd, under) == 0 {
            return false;
        }
    }
    let mut r = RECT::default();
    if ScreenToClient(hwnd, &mut point) == 0 || GetClientRect(hwnd, &mut r) == 0 {
        return false;
    }
    WINDOW.with(|slot| {
        let Ok(slot) = slot.try_borrow() else {
            return false;
        };
        let Some(win) = slot
            .as_ref()
            .filter(|v| !v.waiting && !v.cursor.handle.is_null())
        else {
            return false;
        };
        let Some(img) = &win.shown else { return false };
        let (x, y, w, h) = video_rect(r.right, r.bottom, img);
        if !(x..x + w).contains(&point.x) || !(y..y + h).contains(&point.y) {
            return false;
        }
        SetCursor(win.cursor.handle);
        true
    })
}

// 按像素中心插值预乘透明度的 BGRA 数据，
// 使普通缩放和高 DPI 屏幕上的细白边都保持清晰。
fn scale(data: &[u8], pixels: &mut [u8], w: usize, h: usize) {
    let (sw, sh) = (data[0] as usize, data[1] as usize);
    let src = &data[4..];
    if (sw, sh) == (w, h) {
        pixels.copy_from_slice(src);
        return;
    }
    let axis = |p: usize, from: usize, to: usize| {
        let t = ((p as f32 + 0.5) * from as f32 / to as f32 - 0.5).max(0.0);
        (t as usize, (t as usize + 1).min(from - 1), t.fract())
    };
    for y in 0..h {
        let (y0, y1, dy) = axis(y, sh, h);
        for x in 0..w {
            let (x0, x1, dx) = axis(x, sw, w);
            for channel in 0..4 {
                let at = |x: usize, y: usize| src[(y * sw + x) * 4 + channel] as f32;
                let row = |y| at(x0, y) * (1.0 - dx) + at(x1, y) * dx;
                pixels[(y * w + x) * 4 + channel] =
                    (row(y0) * (1.0 - dy) + row(y1) * dy).round() as u8;
            }
        }
    }
}

unsafe fn create(data: &[u8], dpi: u32) -> HCURSOR {
    if data.len() <= 4 || !crate::wire::valid_cursor(data) {
        return null_mut();
    }
    let dim = |v: u8| ((u32::from(v) * dpi.clamp(96, 480) + 96) / 192).clamp(1, 128);
    let (w, h) = (dim(data[0]), dim(data[1]));
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = null_mut();
    let color = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color.is_null() {
        return null_mut();
    }
    let mut cursor = null_mut();
    if !bits.is_null() {
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u8>(), (4 * w * h) as usize);
        scale(data, pixels, w as usize, h as usize);
        if pixels.chunks_exact(4).any(|px| px[3] != 0) {
            let zeros = vec![0u16; (w.div_ceil(16) * h) as usize];
            let mask = CreateBitmap(w as i32, h as i32, 1, 1, zeros.as_ptr().cast());
            if !mask.is_null() {
                let hot = |v: u8, n: u8, size: u32| {
                    ((u32::from(v) * size + u32::from(n) / 2) / u32::from(n)).min(size - 1)
                };
                cursor = CreateIconIndirect(&ICONINFO {
                    fIcon: 0,
                    xHotspot: hot(data[2], data[0], w),
                    yHotspot: hot(data[3], data[1], h),
                    hbmMask: mask,
                    hbmColor: color,
                });
                DeleteObject(mask);
            }
        }
    }
    DeleteObject(color);
    cursor
}

#[cfg(test)]
pub(super) unsafe fn smoke() {
    let mut shape = vec![0; 4 + 56 * 80 * 4];
    shape[..4].copy_from_slice(&[56, 80, 12, 16]);
    assert!(create(&shape, 96).is_null());
    shape[4..].fill(255);
    for dpi in [96, 144, 192] {
        let cursor = create(&shape, dpi);
        assert!(!cursor.is_null());
        let mut info = ICONINFO::default();
        assert_ne!(GetIconInfo(cursor, &mut info), 0);
        assert_eq!(info.fIcon, 0);
        assert_eq!((info.xHotspot, info.yHotspot), (dpi / 16, dpi / 12));
        DeleteObject(info.hbmMask);
        DeleteObject(info.hbmColor);
        assert_ne!(DestroyCursor(cursor), 0);
    }
}
