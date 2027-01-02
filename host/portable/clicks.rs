// SPDX-License-Identifier: GPL-3.0-or-later
//! Quartz 无法从合成的按下和抬起事件推断连续点击次数。
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
pub(crate) struct Clicks {
    press: Option<Instant>,
    position: (f64, f64),
    button: u8,
    count: i64,
    held: bool,
}

impl Clicks {
    pub fn event(
        &mut self,
        button: u8,
        down: bool,
        point: (f64, f64),
        now: Instant,
        interval: Duration,
    ) -> i64 {
        if (self.position.0 - point.0).abs() > 4.0
            || (self.position.1 - point.1).abs() > 4.0
            || button >= 4
        {
            self.press = None;
        }
        if !(1..=3).contains(&button) {
            return 0;
        }
        if down {
            let repeated = !self.held
                && self.button == button
                && self
                    .press
                    .is_some_and(|t| now.saturating_duration_since(t) <= interval);
            self.count = if repeated { (self.count + 1).min(3) } else { 1 };
            self.button = button;
            self.press = Some(now);
            self.position = point;
            self.held = true;
        } else if self.button == button {
            self.held = false;
        } else {
            return 1;
        }
        self.count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_click_requires_two_nearby_complete_pairs() {
        let mut c = Clicks::default();
        let t = Instant::now();
        let mut send = |b, d, x, ms| {
            c.event(
                b,
                d,
                (x, 100.0),
                t + Duration::from_millis(ms),
                Duration::from_millis(500),
            )
        };
        assert_eq!(send(1, true, 1., 0), 1);
        assert_eq!(send(1, false, 1., 50), 1);
        assert_eq!(send(1, true, 2., 120), 2);
        assert_eq!(send(1, false, 2., 148), 2);
        assert_eq!(send(3, true, 2., 225), 1);
        assert_eq!(send(3, false, 2., 251), 1);
        assert_eq!(send(3, true, 2., 800), 1);
        send(0, false, 22., 820);
        send(3, false, 2., 830);
        assert_eq!(send(3, true, 2., 840), 1);
        send(3, false, 2., 850);
        send(4, true, 2., 860);
        assert_eq!(send(3, true, 2., 870), 1);
    }
}
