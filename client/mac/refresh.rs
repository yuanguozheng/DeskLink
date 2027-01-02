// SPDX-License-Identifier: GPL-3.0-or-later
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
#[derive(Default)]
pub(super) struct Refresh {
    screen: u32,
    native: usize,
    phase: Phase,
}
#[derive(Default)]
struct Phase {
    slot: Option<Instant>,
    last_ready: Option<Instant>,
    collision: Option<Instant>,
    protect_until: Option<Instant>,
}

impl Phase {
    // A single late frame should not cost every subsequent frame an extra
    // refresh. Only arm after two pictures would compete for an occupied
    // tick despite normal scheduling. Renew on actual late arrivals only.
    fn protect(&mut self, ready: Instant, gap: Duration, conflict: bool) -> bool {
        if self.protect_until.is_some_and(|until| ready < until) {
            if gap >= Duration::from_millis(24) {
                self.protect_until = Some(ready + Duration::from_secs(1));
            }
            return true;
        }
        if conflict {
            let prev = self.collision.replace(ready);
            if prev.is_some_and(|at| ready.duration_since(at) <= Duration::from_millis(1250)) {
                self.collision = None;
                self.protect_until = Some(ready + Duration::from_secs(1));
                return true;
            }
        }
        false
    }

    fn due(&mut self, ready: Instant, to_tick: i64, period: i64) -> Option<Instant> {
        // Only use a fresh, fixed 60 or 59.94 Hz reference. In particular,
        // a previous clock cannot drive a different screen after a move.
        if !(16_600_000..=16_750_000).contains(&period) || to_tick.unsigned_abs() > 50_000_000 {
            *self = Self::default();
            return None;
        }
        let gap = if let Some(prev) = self.last_ready {
            if ready < prev || ready.duration_since(prev) > Duration::from_millis(50) {
                *self = Self::default();
                Duration::ZERO
            } else {
                ready.duration_since(prev)
            }
        } else {
            Duration::ZERO
        };
        self.last_ready = Some(ready);

        const GRACE: i64 = 900_000;
        const NORMAL: i64 = 8_000_000;
        let mut offset = (to_tick + GRACE).rem_euclid(period) - GRACE;
        let first = ready + Duration::from_nanos(offset.max(0) as u64);
        let occupied = self.slot.is_some_and(|last| {
            first.saturating_duration_since(last).as_nanos() < (period / 2) as u128
        });
        let protected = self.protect(ready, gap, occupied && offset > NORMAL);
        let limit = if protected { 14_000_000 } else { NORMAL };
        let reserve = occupied && offset <= limit;
        // On extended holds, enqueue earlier within the same target cycle
        // to leave room for a burst in the decoder. Never bank a second tick.
        let lead = if reserve && offset > NORMAL {
            11_000_000
        } else {
            6_400_000
        };
        if reserve {
            offset += period;
        }
        self.slot = Some(ready + Duration::from_nanos(offset.max(0) as u64));
        Some(ready + Duration::from_nanos((offset - lead).max(0) as u64))
    }
}

#[cfg(target_os = "macos")]
extern "C" {
    fn dl_refresh_start(screen: u32) -> usize;
    fn dl_refresh_read(clock: usize, ns: *mut i64) -> u64;
    fn dl_refresh_end(clock: usize);
}
#[cfg(target_os = "macos")]
impl Refresh {
    pub fn deadline(
        &mut self,
        screen: u32,
        arrived: Instant,
        ready: Instant,
        reset: bool,
    ) -> Option<Instant> {
        if screen != self.screen {
            unsafe { dl_refresh_end(self.native) };
            self.native = if screen > 0 {
                unsafe { dl_refresh_start(screen) }
            } else {
                0
            };
            self.screen = screen;
            self.phase = Phase::default();
        }
        if reset || self.native == 0 {
            self.phase = Phase::default();
            return None;
        }
        let now = Instant::now();
        let mut ns = 0;
        let p = unsafe { dl_refresh_read(self.native, &mut ns) };
        let age = now.saturating_duration_since(ready);
        if age > Duration::from_millis(8) || now.elapsed() > Duration::from_micros(300) {
            self.phase = Phase::default();
            return None;
        }
        let due = self
            .phase
            .due(ready, ns.saturating_add(age.as_nanos() as i64), p as i64)?;
        Some(due.min(arrived + Duration::from_millis(32)).max(ready))
    }
}
#[cfg(target_os = "macos")]
impl Drop for Refresh {
    fn drop(&mut self) {
        unsafe { dl_refresh_end(self.native) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PERIOD: i64 = 16_666_667;

    #[test]
    fn same_deadline_across_callback_boundary() {
        let now = Instant::now();
        for period in [PERIOD, 16_683_333] {
            let expected = now + Duration::from_micros(3_600);
            for phase in [10_000_000 - period, 10_000_000, 10_000_000 + period] {
                assert_eq!(Phase::default().due(now, phase, period), Some(expected));
            }
        }
    }

    #[test]
    fn preserve_a_slot_for_close_arrivals_without_growing_a_queue() {
        let now = Instant::now();
        let mut phase = Phase::default();
        assert_eq!(phase.due(now, 5_000_000, PERIOD), Some(now));
        let next = now + Duration::from_millis(2);
        assert_eq!(
            phase.due(next, 3_000_000, PERIOD),
            Some(now + Duration::from_nanos(15_266_667))
        );
        for _ in 0..100 {
            assert!(
                phase.due(next, 3_000_000, PERIOD).unwrap()
                    <= next + Duration::from_nanos(PERIOD as u64)
            );
        }
        let idle = now + Duration::from_secs(1);
        assert_eq!(phase.due(idle, -800_000, PERIOD), Some(idle));
    }

    #[test]
    fn reject_lost_ticks_and_non_60_hz_screens() {
        let now = Instant::now();
        let mut phase = Phase::default();
        for (offset, period) in [
            (0, 0),
            (0, 8_333_333),
            (0, 20_000_000),
            (i64::MIN, PERIOD),
            (50_000_001, PERIOD),
        ] {
            phase.slot = Some(now);
            assert!(phase.due(now, offset, period).is_none());
            assert!(phase.slot.is_none());
        }
    }

    #[test]
    fn only_repeated_conflicts_extend_the_reservation() {
        for period in [PERIOD, 16_683_333] {
            let t = Instant::now();
            let step = Duration::from_nanos(period as u64);
            let mut phase = Phase::default();
            for i in 0..2 {
                let start = t + step * i;
                let normal = start + Duration::from_micros(8600);
                assert_eq!(phase.due(start, 15_000_000, period), Some(normal));
                let follow = start + Duration::from_millis(5);
                let deadline = phase.due(follow, 10_000_000, period).unwrap();
                if i == 0 {
                    assert_eq!(deadline, normal);
                    assert_eq!(phase.protect_until, None);
                } else {
                    assert_eq!(deadline, start + step + Duration::from_millis(4));
                    assert_eq!(phase.protect_until, Some(follow + Duration::from_secs(1)));
                }
            }
        }
    }

    #[test]
    fn regular_cadence_expires_protection_and_late_frames_can_renew_it() {
        let t = Instant::now();
        let mut phase = Phase::default();
        assert!(!phase.protect(t, Duration::ZERO, true));
        let gap = Duration::from_millis(25);
        let start = t + gap;
        assert!(phase.protect(start, gap, true));
        let later = start + Duration::from_millis(950);
        assert!(phase.protect(later, gap, false));
        let end = later + Duration::from_secs(1);
        let step = Duration::from_nanos(PERIOD as u64);
        assert!(phase.protect(end - step, step, true));
        assert!(!phase.protect(end, step, true));
        assert!(!phase.protect(end + Duration::from_secs(2), step, true));
    }

    #[test]
    fn idle_backwards_and_invalid_clocks_clear_burst_history() {
        let t = Instant::now();
        for (time, period) in [
            (t + Duration::from_millis(51), PERIOD),
            (t - Duration::from_millis(1), PERIOD),
            (t + Duration::from_millis(4), 8_333_333),
        ] {
            let mut phase = Phase {
                last_ready: Some(t),
                slot: Some(t + Duration::from_millis(14)),
                collision: Some(t),
                protect_until: Some(t + Duration::from_secs(1)),
            };
            phase.due(time, 10_000_000, period);
            assert!(phase.collision.is_none());
            assert!(phase.protect_until.is_none());
        }
    }

    #[test]
    fn extended_slots_stay_bounded_even_if_the_source_floods_the_queue() {
        let mut now = Instant::now();
        let mut phase = Phase {
            protect_until: Some(now + Duration::from_secs(60)),
            ..Phase::default()
        };
        for i in 0..20_000 {
            let offset = (i * 334_411_i64 % PERIOD) - 900_000;
            let due = phase.due(now, offset, PERIOD).unwrap();
            assert!((now..=now + Duration::from_millis(20)).contains(&due));
            now += Duration::from_micros(422);
        }
    }
}
