use super::*;
pub(super) unsafe fn paint(hwnd: HWND) -> LRESULT {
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
            #[allow(irrefutable_let_patterns)]
            if let Pixels::Bgra(bytes) = &v.pixels {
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
                    bytes.as_ptr().cast(),
                    &bi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                draw_notice(dc, &r, cell.borrow().as_ref().unwrap());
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
    0
}

// DXGI 使用独立的无交互子窗口，父窗口仍用 GDI 绘制状态和黑边。
// 这样刷新状态时无需重建交换链。
#[derive(Clone, Copy)]
pub(super) struct Canvas {
    video: HWND,
    notice: HWND,
}
impl Default for Canvas {
    fn default() -> Self {
        Self {
            video: null_mut(),
            notice: null_mut(),
        }
    }
}
impl Canvas {
    pub unsafe fn new(hwnd: HWND) -> Self {
        #[cfg(win_d3d11)]
        if crate::session::setting("WIN_VIDEO") != "legacy" {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: w!("DeskLinkSurface"),
                lpfnWndProc: Some(surface),
                ..Default::default()
            };
            RegisterClassW(&class);
            let child = |name: *const u16| {
                CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    class.lpszClassName,
                    name,
                    WS_CHILD | WS_DISABLED | WS_CLIPSIBLINGS,
                    0,
                    0,
                    16,
                    16,
                    hwnd,
                    null_mut(),
                    instance,
                    null(),
                )
            };
            let video = child(null());
            if !video.is_null() {
                let notice = child(null());
                if !notice.is_null() {
                    return Self { video, notice };
                }
                DestroyWindow(video);
            }
        }
        let _ = hwnd;
        Self::default()
    }
    pub fn target(&self) -> usize {
        self.video as usize
    }
}

#[cfg(win_d3d11)]
unsafe extern "system" fn surface(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST => HTTRANSPARENT as _,
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            WINDOW.with(|s| {
                if let Some(v) = s.borrow().as_ref().filter(|v| v.canvas.notice == hwnd) {
                    let mut rect = RECT::default();
                    GetClientRect(hwnd, &mut rect);
                    draw_notice(dc, &rect, v);
                }
            });
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn draw_notice(dc: HDC, bounds: &RECT, state: &Window) {
    let Some((text, until)) = &state.notice else {
        return;
    };
    if *until <= Instant::now() {
        return;
    }
    let mut rect = *bounds;
    if state.shown.as_ref().is_some_and(|s| !s.texture()) {
        rect = RECT {
            left: 12,
            right: rect.right - 12,
            top: rect.bottom - 55,
            bottom: rect.bottom - 15,
        };
    }
    FillRect(dc, &rect, GetStockObject(BLACK_BRUSH) as _);
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, 0xffffff);
    let old = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
    DrawTextW(
        dc,
        text.as_ptr(),
        -1,
        &mut rect,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(dc, old);
}

pub(super) unsafe fn layout(hwnd: HWND) {
    let mut rect = RECT::default();
    GetClientRect(hwnd, &mut rect);
    let Some((canvas, area, notice)) = WINDOW.with(|s| {
        let s = s.try_borrow().ok()?;
        let state = s.as_ref()?;
        let area = state
            .shown
            .as_ref()
            .filter(|image| image.texture())
            .map(|img| video_rect(rect.right, rect.bottom, img));
        Some((state.canvas, area, state.notice.is_some()))
    }) else {
        return;
    };
    if canvas.video.is_null() {
        return;
    }
    // SetWindowPos 可能重入窗口过程，调用期间必须释放 RefCell 借用。
    if let Some((x, y, w, h)) = area.filter(|(_, _, w, h)| *w > 0 && *h > 0) {
        SetWindowPos(
            canvas.video,
            HWND_BOTTOM,
            x,
            y,
            w,
            h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    } else {
        ShowWindow(canvas.video, SW_HIDE);
    }
    if notice && area.is_some() && rect.right > 32 && rect.bottom > 55 {
        SetWindowPos(
            canvas.notice,
            HWND_TOP,
            12,
            rect.bottom - 55,
            rect.right - 24,
            40,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        InvalidateRect(canvas.notice, null(), 0);
    } else {
        ShowWindow(canvas.notice, SW_HIDE);
    }
}
