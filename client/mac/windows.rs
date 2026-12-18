//! 一个 AppKit 事件循环，按视图分发事件。调用 AppKit 或进入模态循环前释放注册表借用。
use super::*;
use crate::mac_menu::{Dispatcher, Windows};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

thread_local! {
    static WINDOWS: RefCell<Windows<App>> = const { RefCell::new(Windows::new()) };
    static CHOOSING: Cell<bool> = const { Cell::new(false) };
    static ITEMS: RefCell<Vec<(usize,Id)>> = const { RefCell::new(Vec::new()) };
}

pub fn current() -> Id {
    WINDOWS.with_borrow(Windows::current)
}

pub fn lookup(id: Id) -> Option<Rc<Dispatcher<App>>> {
    WINDOWS.with_borrow(|w| w.get(id))
}

pub fn items(app: Id) -> Vec<(usize, Id)> {
    if ITEMS.with_borrow(|items| items.is_empty()) {
        let items = menu(app, get!(app, "delegate"));
        ITEMS.replace(items);
    }
    ITEMS.with_borrow(Clone::clone)
}

pub fn choosing() -> bool {
    CHOOSING.get()
}

pub fn choose(app: Id, bar: Id, o: &mut Options) -> bool {
    if CHOOSING.replace(true) {
        return false;
    }
    let edit = group(bar, "编辑");
    let items = ITEMS.with_borrow(Clone::clone);
    // 地址框中的复制粘贴交给系统文本编辑器，不能再向原主机转发。
    for &(tag, it) in &items {
        if matches!(tag, 17 | 18) {
            say!(it, "setKeyEquivalent:", ns(""))
        }
    }
    let accepted = chooser(app, edit, o);
    let idx = invoke!(isize, bar, "indexOfItemWithSubmenu:", edit);
    if idx >= 0 {
        say!(bar, "removeItemAtIndex:", idx)
    }
    for &(tag, it) in &items {
        if matches!(tag, 17 | 18) {
            say!(
                it,
                "setKeyEquivalent:",
                ns(if tag == 17 { "c" } else { "v" })
            )
        }
    }
    if let Some(d) = lookup(current()) {
        d.route(None, |a| a.board.discard_changes(), App::action);
    }
    CHOOSING.set(false);
    accepted
}

pub fn open_next(app: Id) -> Result<()> {
    if choosing() || get!(app, "modalWindow") != 0 {
        return Ok(());
    }
    let mut o = Options::parse()?;
    o.direct = false;
    o.addr.clear();
    if let Some(d) = lookup(current()) {
        if let Some(a) = d.view.borrow().as_ref() {
            o.sync = a.board.enabled;
        }
    }
    start(app, o, 0)?;
    Ok(())
}

pub fn register(a: App) {
    let view = a.view;
    WINDOWS.with_borrow_mut(|w| w.insert(view, a));
    focus(view);
}

pub fn focus(view: Id) {
    let Some((d, changed)) = WINDOWS.with_borrow_mut(|w| w.focus(view)) else {
        return;
    };
    d.route(
        None,
        |a| {
            if changed {
                a.board.discard_changes();
            }
            a.refresh_menu();
        },
        App::action,
    );
}

pub fn retire(view: Id, d: &Dispatcher<App>, closed: bool) {
    let Ok(mut state) = d.view.try_borrow_mut() else {
        return;
    };
    if !state.as_ref().is_some_and(|a| a.closing) {
        return;
    }
    let a = state.take().unwrap();
    drop(state);
    let active = current() == view;
    WINDOWS.with_borrow_mut(|w| w.remove(view));
    say!(a.timer, "invalidate");
    say!(a.win, "setDelegate:", 0usize);
    a.controls.close();
    if !closed {
        say!(a.win, "close")
    }
    // 窗口可能还在发送 windowWillClose:，推迟到事件池结束时释放。
    say!(a.win, "autorelease");
    ui_log!(
        "mac_menu phase=closed window={} remaining={}",
        get!(a.win, "windowNumber"),
        WINDOWS.with_borrow(Windows::len)
    );
    if current() == 0 {
        if !choosing() {
            stop(a.app)
        }
    } else if active {
        let next = current();
        if let Some(other) = lookup(next) {
            other.route(
                None,
                |a| {
                    a.board.discard_changes();
                    a.refresh_menu();
                },
                App::action,
            );
        }
    }
}

pub fn shutdown() {
    let all = WINDOWS.with_borrow_mut(std::mem::take);
    for d in all.into_dispatchers() {
        d.route(
            None,
            |a| {
                a.quit();
                say!(a.timer, "invalidate");
                say!(a.win, "setDelegate:", 0usize);
                say!(a.win, "orderOut:", 0usize);
                say!(a.win, "autorelease");
            },
            App::action,
        );
    }
}
