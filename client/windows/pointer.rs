// SPDX-License-Identifier: GPL-3.0-or-later
#[derive(Default, Clone, Copy)]
pub(super) struct Pointer {
    remainder: [i32; 2],
    buttons: u8,
}

impl Pointer {
    // Mac 的 Quartz 滚动每行按 10 点换算。尊重 Windows 的行数和
    // 字符数设置，保留不足一个像素的余量。
    pub fn pixels(&mut self, horizontal: bool, delta: i16, units: u32) -> (i16, i16) {
        let value = &mut self.remainder[horizontal as usize];
        *value += i32::from(delta) * units.min(100) as i32 * 10;
        let points = (*value / 120).clamp(-2048, 2048) as i16;
        *value %= 120;
        if horizontal {
            (-points, 0)
        } else {
            (0, points)
        }
    }
    // WM_MOUSEWHEEL 和 WM_MOUSEHWHEEL 均可能包含不足一格或多格的位移。
    // 兼容协议按方向按钮逐格发送。
    pub fn wheel(&mut self, horizontal: bool, delta: i16) -> (u8, u32) {
        const DETENT: i32 = 120;
        let value = &mut self.remainder[horizontal as usize];
        *value += i32::from(delta);
        let steps = *value / DETENT;
        *value %= DETENT;
        let key = match (horizontal, steps > 0) {
            (false, true) => 4,
            (false, false) => 5,
            (true, true) => 7,
            (true, false) => 6,
        };
        (key, steps.unsigned_abs().min(32))
    }

    pub fn button(&mut self, key: u8, down: bool) -> bool {
        let mask = 1 << key;
        let changed = (self.buttons & mask != 0) != down;
        if changed {
            self.buttons ^= mask;
        }
        changed
    }

    pub fn dragging(&self) -> bool {
        self.buttons != 0
    }
}

#[cfg(test)]
mod tests {
    use super::Pointer;
    #[test]
    fn fractional_pixels_dont_accumulate_roundoff() {
        let mut p = Pointer::default();
        for _ in 0..3 {
            assert_eq!(p.pixels(false, 1, 3), (0, 0));
        }
        assert_eq!(p.pixels(true, 120, 3), (-30, 0));
        assert_eq!(p.pixels(false, 1, 3), (0, 1));
        assert_eq!(p.pixels(true, -60, 1), (5, 0));
        assert_eq!(p.pixels(false, -240, 3), (0, -60));
        assert_eq!(p.pixels(false, i16::MIN, u32::MAX), (0, -2048));
    }
    #[test]
    fn independent_wheels_preserve_distance_and_reverse() {
        let mut p = Pointer::default();
        for _ in 0..3 {
            assert_eq!(p.wheel(false, 30).1, 0);
            assert_eq!(p.wheel(true, -30).1, 0);
        }
        assert_eq!(p.wheel(false, 30), (4, 1));
        assert_eq!(p.wheel(true, -30), (6, 1));
        assert_eq!(p.wheel(false, -330), (5, 2));
        assert_eq!(p.wheel(false, 90).1, 0);
        assert_eq!(p.wheel(false, 110).1, 0);
        assert_eq!(p.wheel(true, 240), (7, 2));
        assert_eq!(p.wheel(false, 10), (4, 1));
        assert_eq!(p.wheel(false, i16::MIN), (5, 32));
    }
    #[test]
    fn capture_until_last_button_up() {
        let mut p = Pointer::default();
        assert!(!p.button(1, false));
        assert!(p.button(1, true));
        assert!(!p.button(1, true));
        assert!(p.button(3, true));
        assert!(p.button(1, false));
        assert!(p.dragging());
        assert!(p.button(3, false));
        assert!(!p.dragging());
    }
}
