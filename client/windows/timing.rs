// SPDX-License-Identifier: GPL-3.0-or-later
//! 为 60 Hz 桌面平滑短时抖动。空闲后的第一帧立即显示。
use std::time::{Duration, Instant};

const STEP: Duration = Duration::from_nanos(16_666_667);
const LEAD_US: i64 = 3_650;
// D3D11VA 解码 AVC 后立即提交。4K 拖动回放中，
// 让这两步一起靠近垂直消隐期可减少跳帧。
const AVC_LEAD_US: i64 = 1_750;
// 硬解 HEVC 的到帧时刻落在刷新边界附近时，把提交放在边界后的稳定区。
const HEVC_AFTER_US: i64 = 3_200;
const HEVC_DRIFT_US: i64 = 3_150;
const HEVC_SPREAD_US: i64 = 3_150;
const PHASE_SAMPLES: usize = 32;
const PERIOD_US: i64 = 16_667;
// 通常等待 0 至 13 ms。限制早到帧的最长等待，
// 避免网络抖动直接影响提交时刻。
const MAX_WAIT: Duration = Duration::from_millis(16);

// AVC 帧按计划等待结束时，下一帧可能已经到达。
// 只计入实际积压、定时器超时和解码耗时，
// 扣除主动等待，避免误丢按时完成的画面。
pub(super) fn superseded(age: Duration, scheduled: Duration) -> bool {
    age.saturating_sub(scheduled.min(MAX_WAIT)) >= MAX_WAIT
}

// DXGI 的显示计数会延迟更新，不能用跳变量直接统计丢帧。
// 只在连续播放中观察停滞与跳变，空闲、切流或统计失效时立即复位。
#[derive(Default)]
struct FlipHistory {
    previous: u32,
    recent: u16,
    stalled: bool,
    guard: u16,
    // 保护结束后仍观察三秒，若问题马上复现则延长下一轮。
    retry: u16,
    // 最近 16 次提交中，显示计数前进两帧的位置。
    doubled: u16,
}

impl FlipHistory {
    fn record(&mut self, shown: u32) {
        let step = shown.wrapping_sub(self.previous);
        if shown == 0 || step > 8 {
            // 计数不连续（重建交换链、窗口重新可见等）时只建立新基线。
            *self = Self {
                previous: shown,
                ..Self::default()
            };
            return;
        }
        self.recent = self.recent.saturating_sub(1);
        self.guard = self.guard.saturating_sub(1);
        self.retry = self.retry.saturating_sub(1);
        self.doubled = (self.doubled << 1) | u16::from(self.previous != 0 && step == 2);
        let mut protect = self.doubled.count_ones() >= 3;
        if self.previous != 0 && step >= 3 {
            // 计数停滞后紧接大跳变，或三秒内反复跳变时，增加合成余量。
            // 孤立的一次停滞后只前进两帧时，仍使用较短等待。
            if self.stalled || self.recent > 0 {
                protect = true;
            }
            self.recent = 180;
        }
        // 回到短等待后若很快再次发生连续跳变，延长保护期，避免每六秒重试。
        if protect && self.guard == 0 {
            self.guard = if self.retry > 0 { 1_800 } else { 360 };
            self.retry = self.guard + 180;
            self.doubled = 0;
        }
        self.stalled = step == 0 && self.previous != 0;
        self.previous = shown;
    }
}

#[derive(Default)]
pub(super) struct Clock {
    pub(super) hardware_avc: bool,
    flips: FlipHistory,
    sample: Option<Instant>,
    base: Option<Instant>,
    blank: Option<Instant>,
    phase: [i64; PHASE_SAMPLES],
    count: usize,
    offset: i64,
    wrapped: bool,
    // 近期解码就绪时刻太分散，不能稳定地落在延长等待的同一侧。
    spread_hold: u8,
}

fn micros(t: Instant, base: Instant) -> i64 {
    t.saturating_duration_since(base).as_micros() as i64
        - base.saturating_duration_since(t).as_micros() as i64
}
fn shifted(t: Instant, us: i64) -> Instant {
    let d = Duration::from_micros(us.unsigned_abs());
    if us >= 0 {
        t + d
    } else {
        t.checked_sub(d).unwrap_or(t)
    }
}

impl Clock {
    pub(super) fn record_hevc(&mut self, shown: u32) {
        self.flips.record(shown);
    }

    pub fn observe(&mut self, now: Instant, tick: i64, blank: i64) {
        self.blank = if (16_550..=16_780).contains(&tick) && (-33_334..=33_334).contains(&blank) {
            Some(shifted(now, blank))
        } else {
            None
        };
    }
    pub fn due(&mut self, arrival: Instant, ready: Instant, reset: bool) -> Instant {
        let last = self.sample.replace(arrival);
        let next = self.base.map_or(ready, |t| t + STEP);
        let delta = micros(ready, next);
        if reset
            || self.blank.is_none()
            || last.is_none_or(|t| arrival.saturating_duration_since(t) > STEP * 2)
            || (delta - self.offset).abs() > 32_000
            || ready.saturating_duration_since(arrival) >= STEP
        {
            self.count = 0;
            self.offset = 0;
            self.wrapped = false;
            self.spread_hold = 0;
            self.flips = FlipHistory::default();
            self.base = Some(ready);
            return ready;
        }
        self.base = Some(next);
        self.phase[self.count % self.phase.len()] = delta;
        self.count += 1;
        if self.count < 6 {
            return ready;
        }
        let mut buf = self.phase;
        let sample = &mut buf[..self.count.min(self.phase.len())];
        sample.sort_unstable();
        let mid = sample[sample.len() / 2];
        // 去掉最早、最晚的两个样本，避免一次偶发抖动切换整段等待。
        // 跨度超过可用余量时维持短等待。恢复需连续观察约一秒，
        // 避免移动时频繁改变目标时间。
        let trim = sample.len() / 16;
        let spread = sample[sample.len() - 1 - trim] - sample[trim];
        if sample.len() == PHASE_SAMPLES && spread > HEVC_SPREAD_US {
            self.spread_hold = 60;
        } else {
            self.spread_hold = self.spread_hold.saturating_sub(1);
        }
        // 4K 负载下 DWM 的截止时间会变，提前 12 ms 仍可能错过。
        // 连续画面应落在截止时间的同一侧。中位数跨越消隐边界时，
        // 使用不同的进出阈值，减少反复切换。
        // 晚到的画面无需再等一个刷新周期。
        let phase = (micros(self.blank.unwrap(), next) - mid).rem_euclid(PERIOD_US);
        let mut available = phase;
        // 稳定输入横跨消隐边界时，避开下一轮 DWM 的起点，
        // 以免延迟相差一整个刷新周期。
        self.wrapped = available < if self.wrapped { 1_850 } else { 1_050 };
        if self.wrapped {
            available += PERIOD_US;
        }
        let lead = if self.hardware_avc {
            AVC_LEAD_US
        } else {
            LEAD_US
        };
        let target = if self.flips.previous != 0 && (phase < 4_250 || phase > PERIOD_US - 2_000) {
            // 将刷新点两侧的时刻放入同一坐标系，避免抖动被放大成一整帧。
            // 异常频发时让解码和合成有更多余量，等待上限仍由 MAX_WAIT 约束。
            let until_blank = if phase < 4_250 {
                phase
            } else {
                phase - PERIOD_US
            };
            // 保护期内，解码就绪点可能漂离消隐边界约 2–3 ms。
            // 帧间隔稳定时，4K HEVC 实测在这里直接恢复短等待会连续跳帧。
            // 提前 4.9 ms，使目标等待小于 15 ms，给早到帧留出至少 1 ms。
            // 继续提前时恢复短等待，避免被 16 ms 等待上限截断。
            let after = if self.flips.guard > 0 && (until_blank < 0 || self.wrapped) {
                PERIOD_US - LEAD_US
            } else if self.flips.guard > 0 && self.spread_hold == 0 && until_blank < HEVC_DRIFT_US {
                PERIOD_US - 4_900
            } else {
                HEVC_AFTER_US
            };
            mid + (until_blank + after).max(0)
        } else {
            mid + (available - lead).max(0)
        };
        // 短等待和完整保护相隔约 9.8 ms。实测在两个区域之间缓慢过渡
        // 会漏掉更多画面。大幅变化直接重新定位，小幅漂移仍限速。
        if self.count == 6 || (target - self.offset).abs() >= 9_500 {
            self.offset = target;
        } else {
            self.offset += (target - self.offset).clamp(-200, 220);
        }
        // 中位到达点也要有上限，避免晚到的帧再多等几百微秒。
        let wait = self.offset.min(mid + MAX_WAIT.as_micros() as i64);
        shifted(next, wait).min(arrival + MAX_WAIT).max(ready)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn pacing_is_not_decoder_backlog() {
        assert!(!superseded(Duration::from_micros(16_532), MAX_WAIT));
        assert!(!superseded(
            Duration::from_micros(16_186),
            Duration::from_millis(12)
        ));
        assert!(superseded(MAX_WAIT, Duration::ZERO));
        assert!(superseded(
            Duration::from_millis(19),
            Duration::from_millis(3)
        ));
        assert!(superseded(MAX_WAIT * 2, MAX_WAIT * 4));
    }

    #[test]
    fn nearby_hevc_arrivals_are_kept_on_one_side_of_the_refresh() {
        let start = Instant::now();
        let mut clock = Clock::default();
        for i in 0..100 {
            let t = start + STEP * i;
            let arrived = shifted(t, [-2100, 250, -100, 2050, 0][i as usize % 5]);
            let due = clock.due(arrived, arrived, i == 0);
            if i > 12 {
                assert!((micros(due, t) - 2_000 - HEVC_AFTER_US).abs() <= 1);
            }
            clock.record_hevc(i + 1);
            clock.observe(t, 16_667, 2_000);
        }
        let idle = start + STEP * 115;
        assert_eq!(clock.due(idle, idle, false), idle);
        assert_eq!(clock.flips.previous, 0);
    }

    #[test]
    fn stalled_counter_requires_an_immediately_following_large_jump() {
        for (last, expected) in [(92, 0), (93, 0), (94, 360), (100, 0)] {
            let mut history = FlipHistory::default();
            for id in [91, 91, last] {
                history.record(id);
            }
            assert_eq!(history.guard, expected);
        }
        let mut history = FlipHistory::default();
        for id in [91, 91, 92, 95] {
            history.record(id);
            assert_eq!(history.guard, 0);
        }
    }

    #[test]
    fn repeated_counter_jumps_add_bounded_headroom_and_expire() {
        let mut history = FlipHistory::default();
        for id in [91, 91, 93, 94, 97, 98, 98, 100] {
            history.record(id);
            assert_eq!(history.guard, 0);
        }
        history.record(103);
        assert_eq!(history.guard, 360);
        for id in 104..464 {
            history.record(id);
        }
        assert_eq!(history.guard, 0);
        history.record(466);
        assert_eq!(history.guard, 0);
        history.record(469);
        assert!(history.guard > 0);
        history.record(3);
        assert_eq!((history.guard, history.recent, history.previous), (0, 0, 3));
        history.record(6);
        history.record(9);
        assert!(history.guard > 0);
        history.record(0);
        assert_eq!((history.guard, history.recent, history.previous), (0, 0, 0));
    }

    #[test]
    fn doubled_updates_expire_instead_of_accumulating_across_stable_playback() {
        let mut history = FlipHistory::default();
        let mut shown = 64;
        history.record(shown);
        for _ in 0..5 {
            for advance in [0, 2, 1, 1, 1, 1, 1, 1] {
                shown += advance;
                history.record(shown);
                assert_eq!(history.guard, 0);
            }
        }
        for advance in [0, 2, 0, 2, 0, 2] {
            shown += advance;
            history.record(shown);
        }
        assert!(history.guard > 0 && history.guard <= 360);
        history.record(0);
        assert_eq!((history.guard, history.retry, history.doubled), (0, 0, 0));
    }

    #[test]
    fn near_immediate_relapse_uses_a_bounded_longer_guard() {
        let mut history = FlipHistory::default();
        let mut shown = 200;
        history.record(shown);
        for (cool, expected) in [(0, 360), (90, 1_800), (190, 360)] {
            for _ in 0..cool {
                shown += 1;
                history.record(shown);
            }
            for advance in [0, 2, 0, 2, 0, 2] {
                shown += advance;
                history.record(shown);
            }
            assert_eq!(history.guard, expected);
            for _ in 0..expected {
                shown += 1;
                history.record(shown);
            }
            assert_eq!(history.guard, 0);
        }
    }

    #[test]
    fn guarding_hevc_leaves_room_for_early_frames_and_does_not_delay_late_ones() {
        let now = Instant::now();
        let mut clock = Clock::default();
        let mut shown = 100;
        for i in 0..44 {
            let t = now + STEP * i;
            let at = match i {
                32 => t + MAX_WAIT,
                24 | 29 | 38 => t - Duration::from_micros(2_300),
                _ => t,
            };
            let due = clock.due(at, at, i == 0);
            if i == 32 {
                assert_eq!(due, at);
            } else if i > 20 {
                // STEP 保留纳秒，消隐时间和周期按整微秒计算。
                assert!((micros(due, t) - (3_700 + HEVC_AFTER_US)).abs() <= 1);
            }
            shown += if i == 12 || i == 16 { 3 } else { 1 };
            clock.record_hevc(shown);
            clock.observe(t, 16_667, 3_700);
        }
    }

    #[test]
    fn large_hevc_transition_reanchors_but_small_drift_stays_bounded() {
        let now = Instant::now();
        let mut c = Clock::default();
        for i in 0..120 {
            let t = now + STEP * i;
            let due = c.due(t, t, i == 0);
            assert!(due >= t && due <= t + MAX_WAIT);
            if i == 32 || i == 116 {
                assert!(micros(due, t) > 13_000, "i={i} wait={}", micros(due, t));
            }
            if i == 34 || i == 64 {
                assert!((micros(due, t) - 5_100).abs() <= 2);
            }
            // 反向时刷新点本身提前了 950 µs，目标差小于 9.5 ms。
            if i == 66 {
                assert!((micros(due, t) - 5_320).abs() <= 2);
            }
            c.record_hevc(i + 1);
            // 考察保护退出和重新进入时跨越两个区域的调度。
            // 保护持续有效时的 1.9 ms 相位由下面的漂移测试覆盖。
            c.flips.guard = if (33..=64).contains(&i) { 0 } else { 360 };
            let blank = match i {
                0..=12 | 65.. => 950,
                13..=32 => 1_720,
                _ => 1_900,
            };
            c.observe(t, 16_667, blank);
        }
    }

    #[test]
    fn guarded_hevc_drift_retains_headroom_without_extending_the_wait_limit() {
        let start = Instant::now();
        let mut c = Clock::default();
        let mut shown = 100;
        for i in 0..260 {
            let t = start + STEP * i;
            let ready = if i == 108 {
                t - Duration::from_micros(2_300)
            } else {
                t
            };
            let due = c.due(ready, ready, i == 0);
            assert!(due >= ready && due <= ready + MAX_WAIT);
            let wait = micros(due, t);
            match i {
                // 稳定时仍走短等待。显式构造两次大跳变后，保护持续有效。
                10 => assert!((wait - (1_900 + HEVC_AFTER_US)).abs() <= 2),
                70 => assert!((wait - 13_667).abs() <= 2),
                100 => assert!((wait - 14_767).abs() <= 2),
                108 => assert_eq!(due, ready + MAX_WAIT),
                180 => assert!((wait - (3_300 + HEVC_AFTER_US)).abs() <= 2),
                250 => assert!((wait - 13_967).abs() <= 2),
                _ => (),
            }
            shown += if i == 12 || i == 16 { 3 } else { 1 };
            c.record_hevc(shown);
            let blank = match i {
                0..=71 => 1_900,
                72..=119 => 3_000,
                120..=199 => 3_300,
                _ => 950,
            };
            c.observe(t, 16_667, blank);
        }
    }

    #[test]
    fn wide_jitter_uses_short_wait_and_recovers_after_a_stable_second() {
        let start = Instant::now();
        let mut clock = Clock::default();
        let mut shown = 900;
        for i in 0..260 {
            let t = start + STEP * i;
            let ready = if i < 80 || i >= 240 {
                shifted(t, [-2_400, 0, 0, 2_400][i as usize % 4])
            } else {
                t
            };
            let due = clock.due(ready, ready, i == 0);
            assert!(due >= ready && due <= ready + MAX_WAIT);
            // 显示计数仍在保护期内。持续抖动会截断较早帧的长等待，
            // 稳定后观察至少一秒，再逐渐恢复更多合成余量。
            match i {
                64 | 136 => {
                    assert!(clock.flips.guard > 0 && clock.spread_hold > 0);
                    assert!((micros(due, t) - (2_400 + HEVC_AFTER_US)).abs() < 3);
                }
                216 => {
                    assert_eq!(clock.spread_hold, 0);
                    assert!((micros(due, t) - 14_167).abs() < 3);
                }
                _ => (),
            }
            shown += if i == 38 || i == 42 { 3 } else { 1 };
            clock.record_hevc(shown);
            clock.observe(t, 16_667, 2_400);
        }
        assert!(clock.spread_hold > 0);
        let idle = start + STEP * 265;
        assert_eq!(clock.due(idle, idle, false), idle);
        assert_eq!(clock.spread_hold, 0);
    }

    #[test]
    fn two_isolated_early_and_late_samples_do_not_extend_the_hold() {
        let start = Instant::now();
        let mut clock = Clock::default();
        for i in 0..96 {
            let t = start + STEP * i;
            let ready = shifted(
                t,
                match i {
                    42 | 46 => -3_600,
                    54 | 58 => 3_600,
                    _ => 0,
                },
            );
            let _ = clock.due(ready, ready, i == 0);
            assert_eq!(clock.spread_hold, 0);
            clock.record_hevc(i + 1);
            clock.observe(t, 16_667, 2_200);
        }
    }

    #[test]
    fn hardware_avc_paces_the_decode_and_flip_pair_once() {
        let now = Instant::now();
        for (avc, expected) in [(true, 4_050), (false, 2_150)] {
            let mut clock = Clock {
                hardware_avc: avc,
                ..Clock::default()
            };
            for i in 0..160 {
                let t = now + STEP * i;
                let ready = shifted(t, [0, 0, 275, -300][i as usize % 4]);
                let due = clock.due(ready, ready, i == 0);
                if i > 32 {
                    assert!((micros(due, t) - expected).abs() < 3);
                }
                clock.observe(t, 16_667, 5_800);
            }
            let restart = now + STEP * 170;
            assert_eq!(clock.due(restart, restart, false), restart);
        }
    }

    #[test]
    fn continuous_video_aligns_with_an_output_without_an_extra_frame() {
        let mut clock = Clock::default();
        let now = Instant::now();
        for i in 0..128 {
            let frame = now + STEP * i;
            let jitter = if i == 92 {
                12_000
            } else if i % 3 == 1 {
                -2200
            } else {
                0
            };
            let arrived = shifted(frame, jitter);
            let ready = arrived + Duration::from_micros(500);
            let due = clock.due(arrived, ready, i == 0);
            assert!(due >= ready && due <= arrived + MAX_WAIT);
            if i < 6 || i == 92 {
                assert_eq!(due, ready);
            }
            if i > 6 && i != 92 {
                assert!((micros(due, frame) - 6_350).abs() < 15);
            }
            clock.observe(frame, 16667, 10000);
        }
        let restart = now + STEP * 134;
        assert_eq!(clock.due(restart, restart, false), restart);
    }

    #[test]
    fn near_vblank_stays_in_one_slot_under_small_jitter() {
        let now = Instant::now();
        for initial in [-600, -100, 100, 600] {
            let mut clock = Clock::default();
            let mut previous = now;
            for i in 0..150 {
                let frame = now + STEP * i;
                let arrival = shifted(frame, if i % 2 == 0 { -850 } else { 850 });
                let ready = arrival + Duration::from_micros(200);
                let due = clock.due(arrival, ready, i == 0);
                assert!(due >= ready && due <= arrival + MAX_WAIT);
                if i > 10 {
                    let expected = shifted(frame, 13_017 + initial).min(arrival + MAX_WAIT);
                    assert!(micros(due, expected).abs() <= 1);
                    assert!((micros(due, previous) - 16_667).abs() < 240);
                }
                previous = due;
                clock.observe(frame, 16_667, initial);
            }
        }
    }

    #[test]
    fn steady_source_chooses_a_stable_slot_over_a_whole_refresh() {
        let now = Instant::now();
        for phase in (0..16_667).step_by(100) {
            let mut clock = Clock::default();
            for i in 0..40 {
                let t = now + STEP * i;
                let due = clock.due(t, t, i == 0);
                if i > 10 {
                    let wait = micros(due, t);
                    let lead = (phase - wait).rem_euclid(16_667);
                    assert!((0..=14_100).contains(&wait), "phase={phase} wait={wait}");
                    assert!(
                        (1_000..=LEAD_US + 2).contains(&lead),
                        "phase={phase} lead={lead}"
                    );
                }
                clock.observe(t, 16_667, phase);
            }
        }
    }

    #[test]
    fn early_datagrams_do_not_pull_video_into_the_composition_cutoff() {
        let mut clock = Clock::default();
        let now = Instant::now();
        // 模拟实际接收时小帧提前 2.5 ms 到达的情况。
        // 若强制把每次等待都限制在 13 ms，这类帧会提前提交。
        for i in 0..360 {
            let t = now + STEP * i;
            let at = shifted(t, [0, -2500, 825, -100, 50][i as usize % 5]);
            let ready = at + Duration::from_micros(225);
            let due = clock.due(at, ready, i == 0);
            assert!(due >= ready && due <= at + MAX_WAIT);
            if i > 10 {
                assert!((micros(due, t) - 13_267).abs() <= 2);
            }
            clock.observe(t, 16_667, 250);
        }
    }

    #[test]
    fn invalid_output_or_non_sixty_hz_never_adds_delay() {
        let now = Instant::now();
        for (tick, blank) in [(8333, 3000), (0, 0), (16666, 60000), (33333, 2000)] {
            let mut clock = Clock::default();
            for i in 0..20 {
                let t = now + STEP * i;
                clock.observe(t, tick, blank);
                assert_eq!(clock.due(t, t, false), t);
            }
        }
    }
}
