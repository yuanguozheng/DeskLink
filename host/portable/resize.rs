// SPDX-License-Identifier: GPL-3.0-or-later
//! Schedule native window resizes on the measured 60 Hz Windows desktop.
//! Keep at most one position, never defer a button, wheel or key event.
use std::time::{Duration, Instant};

// A corner drag can arrive just as DWM starts composing. Holding only those
// positions until shortly after vblank avoids losing several desktop updates.
fn delay_us(now: i64, vblank: u64, period: u64, freq: i64) -> u64 {
    if !(100_000..=10_000_000_000).contains(&freq) || now <= 0 || vblank == 0 {
        return 0;
    }
    let hz = freq as u64;
    if period < hz / 61 || period > hz / 59 || (now as u64).abs_diff(vblank) > 2 * period {
        return 0;
    }
    let phase = (now - vblank as i64).rem_euclid(period as i64) as u64;
    let phase_us = phase * 1_000_000 / hz;
    if phase_us < 9_000 {
        return 0;
    }
    (period * 1_000_000 / hz + 1_500 - phase_us).min(9_000)
}

#[derive(Default)]
pub(super) struct Resize {
    window: Option<(usize, i32, i32)>,
    resizing: bool,
    pending: Option<(Instant, u16, u16)>,
    #[cfg(native_amf)]
    timer: bool,
}

impl Resize {
    fn observe(&mut self, window: Option<(usize, i32, i32)>) -> bool {
        self.resizing = match (self.window, window) {
            (Some((old, w, h)), Some((next, nw, nh))) if old == next => {
                self.resizing || (w, h) != (nw, nh)
            }
            _ => false,
        };
        self.window = window;
        self.resizing
    }

    fn defer(&mut self, deadline: Instant, x: u16, y: u16) {
        let first = self.pending.map_or(deadline, |p| p.0.min(deadline));
        self.pending = Some((first, x, y));
    }

    pub(super) fn timeout(&self, now: Instant) -> Duration {
        self.pending.map_or(Duration::from_millis(100), |p| {
            p.0.saturating_duration_since(now)
        })
    }

    pub(super) fn take(&mut self, now: Instant, flush: bool) -> Option<(u16, u16)> {
        if !flush && now < self.pending?.0 {
            return None;
        }
        self.pending.take().map(|(_, x, y)| (x, y))
    }
}

#[cfg(native_amf)]
mod windows {
    use super::*;
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Dwm::*,
        Media::{timeBeginPeriod, timeEndPeriod},
        System::Performance::*,
        UI::WindowsAndMessaging::*,
    };

    fn window() -> Option<(usize, i32, i32)> {
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let mut rect = RECT::default();
        if unsafe { GetGUIThreadInfo(0, &mut gui) } == 0
            || gui.flags & GUI_INMOVESIZE == 0
            || gui.hwndMoveSize.is_null()
            || unsafe { GetWindowRect(gui.hwndMoveSize, &mut rect) } == 0
        {
            return None;
        }
        Some((
            gui.hwndMoveSize as usize,
            rect.right - rect.left,
            rect.bottom - rect.top,
        ))
    }

    impl Resize {
        pub(crate) fn reset(&mut self) {
            self.pending = None;
            self.observe(None);
            if std::mem::take(&mut self.timer) {
                unsafe { timeEndPeriod(1) };
            }
        }

        pub(crate) fn hold(&mut self, x: u16, y: u16) -> bool {
            if !self.observe(window()) {
                self.pending = None;
                return false;
            }
            let mut info = DWM_TIMING_INFO {
                cbSize: size_of::<DWM_TIMING_INFO>() as u32,
                ..Default::default()
            };
            let (mut tick, mut freq) = (0, 0);
            if unsafe { DwmGetCompositionTimingInfo(std::ptr::null_mut(), &mut info) } != 0
                || unsafe { QueryPerformanceFrequency(&mut freq) } == 0
                || unsafe { QueryPerformanceCounter(&mut tick) } == 0
            {
                self.reset();
                return false;
            }
            let us = delay_us(tick, info.qpcVBlank, info.qpcRefreshPeriod, freq);
            if us == 0 {
                self.pending = None;
                return false;
            }
            if !self.timer {
                self.timer = unsafe { timeBeginPeriod(1) } == 0;
                if !self.timer {
                    return false;
                }
            }
            self.defer(Instant::now() + Duration::from_micros(us), x, y);
            true
        }
    }

    impl Drop for Resize {
        fn drop(&mut self) {
            self.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ignores_translation_until_the_same_window_changes_size() {
        let mut drag = Resize::default();
        assert!(!drag.observe(None));
        assert!(!drag.observe(Some((5, 100, 200))));
        assert!(!drag.observe(Some((5, 100, 200))));
        assert!(drag.observe(Some((5, 101, 200))));
        assert!(drag.observe(Some((5, 101, 200))));
        assert!(!drag.observe(Some((7, 181, 350))));
        assert!(!drag.observe(None));
    }
    #[test]
    fn bounds_delay_and_handles_both_sides_of_vblank() {
        let hz = 10_000_000;
        let now = 50_000_000;
        assert_eq!(delay_us(now, 49_920_000, 166_666, hz), 0);
        assert_eq!(delay_us(now, 49_880_000, 166_666, hz), 6166);
        assert_eq!(delay_us(now, 50_046_666, 166_666, hz), 6166);
        assert_eq!(delay_us(now, 49_910_000, 166_666, hz), 9000);
        for period in [0, 83_333, 333_333, u64::MAX] {
            assert_eq!(delay_us(now, 49_880_000, period, hz), 0);
        }
        assert_eq!(delay_us(now, 1, 166_666, hz), 0);
    }
    #[test]
    fn latest_position_wins_without_pushing_back_deadline() {
        let mut drag = Resize::default();
        let now = Instant::now();
        let at = now + Duration::from_millis(5);
        drag.defer(at, 11, 12);
        drag.defer(at + Duration::from_millis(3), 21, 22);
        assert_eq!(drag.timeout(now), Duration::from_millis(5));
        assert_eq!(drag.take(now, false), None);
        assert_eq!(drag.take(at, false), Some((21, 22)));
        drag.defer(at, 31, 32);
        assert_eq!(drag.take(now, true), Some((31, 32)));
        assert_eq!(drag.take(at, false), None);
    }
}
