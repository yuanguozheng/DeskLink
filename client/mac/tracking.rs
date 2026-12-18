//! AppKit 的 isVisible 表示窗口已排序；通过 WindowServer 核对是否真的在屏上。
use super::{objc::*, NSRunLoopCommonModes};
use crate::mac_menu::{Decision, Tracking};
use std::cell::{Cell, RefCell};

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGWindowListCreate(options: u32, relative: u32) -> Id;
    fn CFArrayGetCount(array: Id) -> isize;
    fn CFArrayGetValueAtIndex(array: Id, index: isize) -> Id;
}

thread_local! {
    static WATCH: RefCell<Tracking> = RefCell::new(Tracking::default());
    static PENDING: Cell<Option<(Id, Point)>> = const { Cell::new(None) };
}

pub fn clear() {
    PENDING.set(None);
}
pub fn pending() -> bool {
    PENDING.get().is_some()
}
pub fn take() -> Option<(Id, Point)> {
    PENDING.take()
}

pub fn event(view: Id, menu: Id, opening: bool) {
    ui_log!(
        "mac_menu phase={} group={}",
        if opening { "open" } else { "close" },
        text(get!(menu, "title"))
    );
    if !opening {
        WATCH.with_borrow_mut(|w| w.close(menu));
        return;
    }
    clear();
    let timer = get!(
        class("NSTimer"),
        "timerWithTimeInterval:target:selector:userInfo:repeats:",
        0.060f64,
        view,
        sel("inspectMenu:"),
        menu,
        true
    );
    WATCH.with_borrow_mut(|w| w.start(menu, timer));
    say!(
        get!(class("NSRunLoop"), "currentRunLoop"),
        "addTimer:forMode:",
        timer,
        NSRunLoopCommonModes
    );
}

extern "C" fn inspect(view: Id, _: Id, timer: Id) {
    if !WATCH.with_borrow(|w| w.timer == timer) {
        say!(timer, "invalidate");
        return;
    }
    let menu = get!(timer, "userInfo");
    let app = get!(class("NSApplication"), "sharedApplication");
    let main = get!(view, "window");
    // 只取窗口编号，不请求窗口标题或图像。空结果不能作为菜单缺失的证据。
    let ids = Owned(unsafe { CGWindowListCreate(1, 0) });
    let count = if ids.0 == 0 {
        0
    } else {
        unsafe { CFArrayGetCount(ids.0) }
    };
    let listed = |w| {
        let n = get!(w, "windowNumber");
        (0..count).any(|i| unsafe { CFArrayGetValueAtIndex(ids.0, i) } == n)
    };
    let desktop =
        yes!(app, "isActive") && get!(app, "modalWindow") == 0 && main != 0 && listed(main);
    let windows = get!(app, "windows");
    let mut anchor = None;
    let mut visible = false;
    let mut details = Vec::new();
    for i in 0..get!(windows, "count") {
        let win = get!(windows, "objectAtIndex:", i);
        let level = invoke!(isize, win, "level");
        if level < 100 || !yes!(win, "isVisible") {
            continue;
        }
        let r = invoke!(Rect, win, "frame");
        let alpha = invoke!(f64, win, "alphaValue");
        let on_screen = listed(win);
        if alpha > 0.1 && get!(win, "screen") != 0 {
            visible |= on_screen;
            anchor.get_or_insert(Point {
                x: r.origin.x + r.size.w * 0.5,
                y: r.origin.y + r.size.h,
            });
        }
        details.push(format!(
            "level={level} rect={:.0},{:.0},{:.0},{:.0} alpha={alpha:.2} listed={on_screen}",
            r.origin.x, r.origin.y, r.size.w, r.size.h
        ));
    }
    let decision = WATCH.with_borrow_mut(|w| w.observe(timer, desktop, anchor.map(|_| visible)));
    ui_log!(
        "mac_menu phase=windows group={} desktop={desktop} decision={decision:?} {}",
        text(get!(menu, "title")),
        details.join(" ")
    );
    if decision == Decision::Retry {
        return;
    }
    say!(timer, "invalidate");
    if let (Decision::Fallback, Some(point)) = (decision, anchor) {
        // 等 AppKit 退出菜单跟踪循环，再从普通窗口弹出同组按钮。
        PENDING.set(Some((menu, point)));
        say!(menu, "cancelTrackingWithoutAnimation");
    }
}

pub fn register(c: Id) {
    unsafe {
        class_addMethod(
            c,
            sel("inspectMenu:"),
            inspect as *const (),
            c"v@:@".as_ptr(),
        );
    }
}
