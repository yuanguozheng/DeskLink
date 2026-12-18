//! AppKit can enter a nested run loop while the outer dispatch owns the view.
//! Never retain a borrowed NSMenuItem or NSEvent across this boundary.
use std::{cell::RefCell, collections::VecDeque};

pub struct Dispatcher<T> {
    pub view: RefCell<Option<T>>,
    pending: RefCell<VecDeque<usize>>,
}
impl<T> Dispatcher<T> {
    pub const fn new() -> Self {
        Self {
            view: RefCell::new(None),
            pending: RefCell::new(VecDeque::new()),
        }
    }
    pub fn route(
        &self,
        click: Option<usize>,
        event: impl FnOnce(&mut T),
        action: fn(&mut T, usize),
    ) {
        let Ok(mut view) = self.view.try_borrow_mut() else {
            if let Some(tag) = click {
                self.pending.borrow_mut().push_back(tag);
            }
            return;
        };
        let Some(a) = view.as_mut() else { return };
        if let Some(tag) = click {
            action(a, tag)
        } else {
            event(a)
        }
        loop {
            // Drop the queue borrow before calling out to another modal loop.
            let Some(tag) = self.pending.borrow_mut().pop_front() else {
                break;
            };
            action(a, tag);
        }
    }
}
pub fn selection(tag: usize) -> Option<std::ops::RangeInclusive<usize>> {
    match tag {
        3..=6 => Some(3..=6),
        10..=13 => Some(10..=13),
        14..=15 => Some(14..=15),
        1008..=1160 => Some(1008..=1160),
        _ => None,
    }
}
// 连续两次都只能看见主窗口、看不见 AppKit 正在跟踪的菜单时才切换。
// 每次打开都换定时器，即使快速重开同一组也不会误用旧采样。
#[derive(Default)]
pub struct Tracking {
    pub menu: usize,
    pub timer: usize,
    missing: bool,
}
#[derive(Debug, PartialEq)]
pub enum Decision {
    Keep,
    Retry,
    Fallback,
}
impl Tracking {
    pub fn start(&mut self, menu: usize, timer: usize) {
        *self = Self {
            menu,
            timer,
            missing: false,
        };
    }
    pub fn close(&mut self, menu: usize) {
        if self.menu == menu {
            *self = Self::default();
        }
    }
    pub fn observe(&mut self, timer: usize, desktop: bool, popup: Option<bool>) -> Decision {
        if timer == 0 || timer != self.timer {
            return Decision::Keep;
        }
        if desktop && popup == Some(false) {
            if !self.missing {
                self.missing = true;
                return Decision::Retry;
            }
            *self = Self::default();
            return Decision::Fallback;
        }
        *self = Self::default();
        Decision::Keep
    }
}
#[cfg(test)]
mod tests {
    use super::{Decision::*, Tracking};
    #[test]
    fn invisible_popup_requires_two_confirmed_misses() {
        let mut w = Tracking::default();
        w.start(3, 1);
        assert_eq!(w.observe(1, true, Some(false)), Retry);
        assert_eq!(w.observe(1, true, Some(false)), Fallback);
        assert_eq!(w.observe(1, true, Some(false)), Keep);
    }
    #[test]
    fn normal_or_unknown_popup_does_not_cancel_tracking() {
        for (desktop, popup) in [(false, Some(false)), (true, None), (true, Some(true))] {
            let mut w = Tracking::default();
            w.start(3, 1);
            assert_eq!(w.observe(1, true, Some(false)), Retry);
            assert_eq!(w.observe(1, desktop, popup), Keep);
            assert_eq!(w.observe(1, true, Some(false)), Keep);
        }
    }
    #[test]
    fn old_timers_and_other_menu_closes_are_ignored() {
        let mut w = Tracking::default();
        w.start(3, 1);
        assert_eq!(w.observe(1, true, Some(false)), Retry);
        w.close(3);
        assert_eq!(w.observe(1, true, Some(false)), Keep);
        w.start(3, 2);
        w.close(4);
        assert_eq!(w.observe(1, true, Some(false)), Keep);
        assert_eq!(w.observe(2, true, Some(false)), Retry);
        assert_eq!(w.observe(2, true, Some(true)), Keep);
    }
    use super::*;
    #[test]
    fn only_exclusive_settings_are_grouped() {
        for tag in [1, 2, 7, 8, 9, 16, 17, 18, 19, 20, 21, 22, 23] {
            assert!(selection(tag).is_none());
        }
        for tag in [4, 12, 14, 1075] {
            assert!(selection(tag).unwrap().contains(&tag));
        }
    }
    fn click(v: &mut Vec<usize>, tag: usize) {
        v.push(tag);
    }
    #[test]
    fn nested_menu_clicks_are_delivered_once_in_order() {
        let d = Dispatcher::new();
        d.view.replace(Some(vec![]));
        d.route(
            None,
            |v| {
                v.push(1);
                d.route(Some(23), |_| unreachable!(), click);
                d.route(Some(16), |_| unreachable!(), click);
                d.route(None, |_| panic!("do not replay nested ticks"), click);
                v.push(2);
            },
            click,
        );
        d.route(Some(14), |_| unreachable!(), click);
        assert_eq!(d.view.take().unwrap(), [1, 2, 23, 16, 14]);
    }
}
