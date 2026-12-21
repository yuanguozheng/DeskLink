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
// 末项为最后获得焦点的窗口。Rc 仅在主线程使用，允许嵌套消息独立操作其他窗口。
pub struct Windows<T>(Vec<(usize, std::rc::Rc<Dispatcher<T>>)>);
impl<T> Default for Windows<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T> Windows<T> {
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn current(&self) -> usize {
        self.0.last().map_or(0, |p| p.0)
    }
    pub fn insert(&mut self, id: usize, value: T) {
        let d = std::rc::Rc::new(Dispatcher::new());
        d.view.replace(Some(value));
        self.0.push((id, d));
    }
    pub fn get(&self, id: usize) -> Option<std::rc::Rc<Dispatcher<T>>> {
        self.0.iter().find(|p| p.0 == id).map(|p| p.1.clone())
    }
    pub fn focus(&mut self, id: usize) -> Option<(std::rc::Rc<Dispatcher<T>>, bool)> {
        let changed = self.current() != id;
        if changed {
            let i = self.0.iter().position(|p| p.0 == id)?;
            let pair = self.0.remove(i);
            self.0.push(pair);
        }
        Some((self.0.last()?.1.clone(), changed))
    }
    pub fn remove(&mut self, id: usize) {
        self.0.retain(|p| p.0 != id);
    }
    pub fn into_dispatchers(self) -> impl Iterator<Item = std::rc::Rc<Dispatcher<T>>> {
        self.0.into_iter().map(|p| p.1)
    }
}

pub fn host_label(host: &str) -> String {
    let (platform, target) = if let Some(h) = host.strip_prefix("win://") {
        ("Windows", h)
    } else if let Some(h) = host.strip_prefix("mac://") {
        ("macOS", h)
    } else {
        ("Linux", host.strip_prefix("ssh://").unwrap_or(host))
    };
    format!(
        "{} · {}",
        platform,
        target.rsplit('@').next().unwrap_or(target)
    )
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
// 两次采样只记录上屏结果，不干预原生菜单跟踪。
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
    Missing,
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
            return Decision::Missing;
        }
        *self = Self::default();
        Decision::Keep
    }
}
// 画面等比居中，跟踪区与输入坐标使用相同边界。
pub fn video_rect(w: f64, h: f64, vw: f64, vh: f64) -> Option<[f64; 4]> {
    if !(w > 0. && h > 0. && vw > 0. && vh > 0.) {
        return None;
    }
    let k = (w / vw).min(h / vh);
    Some([(w - k * vw) / 2., (h - k * vh) / 2., k * vw, k * vh])
}

#[cfg(test)]
mod tests {
    use super::{Decision::*, Tracking};
    #[test]
    fn focus_rect_excludes_bars_and_empty_video() {
        assert_eq!(
            super::video_rect(960., 720., 3840., 2160.),
            Some([0., 90., 960., 540.])
        );
        assert_eq!(
            super::video_rect(960., 960., 2160., 3840.),
            Some([210., 0., 540., 960.])
        );
        assert_eq!(
            super::video_rect(960., 540., 3840., 2160.),
            Some([0., 0., 960., 540.])
        );
        assert!(super::video_rect(960., 540., 0., 0.).is_none());
        assert!(super::video_rect(0., 540., 3840., 2160.).is_none());
    }

    #[test]
    fn sessions_follow_focus_and_close_independently() {
        let mut windows = Windows::new();
        windows.insert(1, vec![]);
        windows.insert(2, vec![]);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows.current(), 2);
        let a = windows.get(1).unwrap();
        let b = windows.get(2).unwrap();
        a.route(
            None,
            |_| {
                a.route(Some(1035), |_| unreachable!(), click);
                b.route(Some(1055), |_| unreachable!(), click);
            },
            click,
        );
        assert_eq!(*a.view.borrow(), Some(vec![1035]));
        assert_eq!(*b.view.borrow(), Some(vec![1055]));
        assert!(windows.focus(1).unwrap().1);
        assert!(!windows.focus(1).unwrap().1);
        assert!(windows.focus(3).is_none());
        assert_eq!(windows.current(), 1);
        windows.remove(1);
        assert_eq!(windows.current(), 2);
        assert!(windows.get(1).is_none());
        windows.insert(3, vec![]);
        windows.remove(2);
        assert_eq!(windows.current(), 3);
        assert_eq!(windows.into_dispatchers().count(), 1);
    }

    #[test]
    fn titles_distinguish_systems_and_hide_usernames() {
        assert_eq!(host_label("user@desktop"), "Linux · desktop");
        assert_eq!(host_label("win://alice@pc"), "Windows · pc");
        assert_eq!(host_label("mac://fd11::7"), "macOS · fd11::7");
    }
    #[test]
    fn invisible_popup_requires_two_confirmed_misses() {
        let mut w = Tracking::default();
        w.start(3, 1);
        assert_eq!(w.observe(1, true, Some(false)), Retry);
        assert_eq!(w.observe(1, true, Some(false)), Missing);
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
        for tag in [1, 2, 7, 8, 9, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25] {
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
