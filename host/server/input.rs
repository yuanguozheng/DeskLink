use anyhow::{ensure, Result};
use desklink::wire::Cmd;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
type Display = *mut libc::c_void;
#[link(name = "X11")]
extern "C" {
    fn XOpenDisplay(name: *const i8) -> Display;
    fn XDefaultScreen(d: Display) -> i32;
    fn XCloseDisplay(d: Display) -> i32;
    fn XFlush(d: Display) -> i32;
}
#[link(name = "Xtst")]
extern "C" {
    fn XTestFakeKeyEvent(d: Display, k: u32, b: i32, delay: u64) -> i32;
    fn XTestFakeButtonEvent(d: Display, k: u32, b: i32, delay: u64) -> i32;
    fn XTestFakeMotionEvent(d: Display, s: i32, x: i32, y: i32, delay: u64) -> i32;
}
pub struct Input {
    d: Display,
    held: [bool; 256],
    buttons: [bool; 8],
    pub left: Arc<AtomicBool>,
    pub size: (u16, u16),
}
impl Input {
    pub fn open() -> Result<Self> {
        let d = unsafe { XOpenDisplay(std::ptr::null()) };
        ensure!(!d.is_null(), "请先登录 KDE X11 桌面");
        Ok(Self {
            d,
            held: [false; 256],
            buttons: [false; 8],
            left: Default::default(),
            size: (0, 0),
        })
    }
    pub fn dispatch(&mut self, c: Cmd, at: std::time::Instant, trace: bool) {
        self.handle(c);
        if trace {
            let line = format!("path_input dispatch_us={}", at.elapsed().as_micros());
            eprintln!("{line}");
        }
    }
    pub fn handle(&mut self, c: Cmd) {
        unsafe {
            match c {
                Cmd::Key(k, b) if k >= 8 => {
                    XTestFakeKeyEvent(self.d, k as u32, b as i32, 0);
                    self.held[k as usize] = b;
                }
                Cmd::Mouse(x, y, k, b) if self.size.0 > 0 && k < 8 => {
                    let pos = |p: u16, l: u16| ((p as u32 * (l as u32 - 1) + 32767) / 65535) as i32;
                    XTestFakeMotionEvent(
                        self.d,
                        XDefaultScreen(self.d),
                        pos(x, self.size.0),
                        pos(y, self.size.1),
                        0,
                    );
                    if k == 1 {
                        self.left.store(b, Ordering::Release);
                    }
                    if k > 0 {
                        XTestFakeButtonEvent(self.d, k as u32, b as i32, 0);
                        self.buttons[k as usize] = b;
                        if k >= 4 {
                            XTestFakeButtonEvent(self.d, k as u32, 0, 0);
                            self.buttons[k as usize] = false
                        }
                    }
                }
                Cmd::Release => {
                    self.left.store(false, Ordering::Release);
                    for (i, v) in self.held.iter_mut().enumerate() {
                        if *v {
                            XTestFakeKeyEvent(self.d, i as u32, 0, 0);
                            *v = false
                        }
                    }
                    for (i, v) in self.buttons.iter_mut().enumerate() {
                        if *v {
                            XTestFakeButtonEvent(self.d, i as u32, 0, 0);
                            *v = false
                        }
                    }
                }
                _ => return,
            }
            XFlush(self.d);
        }
    }
}
impl Drop for Input {
    fn drop(&mut self) {
        self.handle(Cmd::Release);
        unsafe {
            XCloseDisplay(self.d);
        }
    }
}
