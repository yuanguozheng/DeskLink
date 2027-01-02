// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows 直连桌面的短突发整形。只调节同一帧附近连续大块的提交间隔，
//! 由原来的完整帧回执继续控制画质和码率，文件通道不经过这里。
use std::time::{Duration, Instant};

const INTERVAL: Duration = Duration::from_millis(125);
// 这里约束同一连接的大块突发速度，编码器的目标码率仍由 Link 决定。
const BURST_MBPS: u64 = 600;
const MIN_FLOW_MBPS: u128 = 100;
const MIN_BLOCK: usize = 4096;

#[derive(Default)]
pub(super) struct StreamPacer {
    last: Option<(Instant, u64)>,
    rising: bool,
    active_until: Option<Instant>,
    next: Option<Instant>,
}

impl StreamPacer {
    fn sample(&mut self, now: Instant, total: u64, floor_us: u32, rtt_us: u32) {
        let Some((at, prev)) = self.last.replace((now, total)) else {
            return;
        };
        let elapsed = now.saturating_duration_since(at);
        // 排除空闲、低吞吐以及没有低延迟证据的连接。
        if !(INTERVAL..=4 * INTERVAL).contains(&elapsed)
            || !(1..=1000).contains(&floor_us)
            || u128::from(total.saturating_sub(prev)) * 8 < elapsed.as_micros() * MIN_FLOW_MBPS
        {
            self.active_until = None;
            self.next = None;
            self.rising = false;
            return;
        }
        // 两次高 RTT 才启动。以较低的退出门限续期，避免在一次突发内反复切换。
        let rising = rtt_us >= 3000;
        let active = self.active_until.is_some_and(|t| now < t);
        if (rising && self.rising) || (active && rtt_us >= 2200) {
            self.active_until = Some(now + Duration::from_secs(2));
        }
        self.rising = rising;
    }

    fn deadline(&mut self, now: Instant, len: usize) -> Option<Instant> {
        if len < MIN_BLOCK || self.active_until.is_none_or(|t| now >= t) {
            self.next = None;
            return None;
        }
        // 不积攒欠账。每块单独从实际提交时刻起算，网络阻塞后不补发。
        let due = self.next.unwrap_or(now).max(now);
        self.next = Some(due + Duration::from_nanos(len.min(65519) as u64 * 8000 / BURST_MBPS));
        (due > now).then_some(due)
    }

    #[cfg(windows)]
    pub(super) fn before_write(&mut self, tcp: &std::net::TcpStream, len: usize) -> bool {
        use std::{mem::size_of, os::windows::io::AsRawSocket};
        use windows_sys::Win32::Networking::WinSock::{TCP_INFO_v0, WSAIoctl, SIO_TCP_INFO};
        if len < MIN_BLOCK {
            self.next = None;
            return true;
        }
        let mut now = Instant::now();
        if self
            .last
            .is_none_or(|(at, _)| now.duration_since(at) >= INTERVAL)
        {
            let mut info = TCP_INFO_v0::default();
            let mut got = 0;
            let version = 0u32;
            let size = size_of::<TCP_INFO_v0>() as u32;
            // 同步查询，所有缓冲区都有效至 WSAIoctl 返回。只在完整收到 v0 时读取。
            let rc = unsafe {
                WSAIoctl(
                    tcp.as_raw_socket() as _,
                    SIO_TCP_INFO,
                    (&version as *const u32).cast(),
                    size_of::<u32>() as u32,
                    (&mut info as *mut TCP_INFO_v0).cast(),
                    size,
                    &mut got,
                    std::ptr::null_mut(),
                    None,
                )
            };
            if rc != 0 || got != size {
                // 不支持统计的套接字立即恢复无整形模式。
                return false;
            }
            self.sample(now, info.BytesOut, info.MinRttUs, info.RttUs);
            now = Instant::now();
        }
        if let Some(due) = self.deadline(now, len) {
            // 一个加密块最多约 874 微秒。毫秒级定时器会吃掉额外的发送预算。
            while Instant::now() < due {
                std::hint::spin_loop();
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steady(now: Instant) -> StreamPacer {
        let mut pace = StreamPacer::default();
        for i in 0..=2 {
            pace.sample(now + INTERVAL * i, u64::from(i) * 2_000_000, 180, 4100);
        }
        pace
    }

    #[test]
    fn only_busy_lan_and_sustained_queueing_qualify() {
        let now = Instant::now();
        for (min, step, times) in [
            (0, 2_000_000, [3500, 3500, 3500]),
            (2000, 2_000_000, [3300, 3100, 3000]),
            (200, 500_000, [5100, 5200, 5300]),
            (160, 2_000_000, [1200, 5300, 2100]),
        ] {
            let mut pace = StreamPacer::default();
            for (i, rtt) in times.into_iter().enumerate() {
                let t = now + INTERVAL * i as u32;
                pace.sample(t, i as u64 * step, min, rtt);
                assert_eq!(pace.deadline(t, 65519), None);
                assert_eq!(pace.deadline(t, 65519), None);
            }
        }
    }

    #[test]
    fn no_debt_after_pause_and_small_writes_go_straight_through() {
        let now = Instant::now();
        let mut pace = steady(now);
        let t = now + INTERVAL * 2;
        assert_eq!(pace.deadline(t, 65519), None);
        assert_eq!(
            pace.deadline(t, 65519),
            Some(t + Duration::from_nanos(65519 * 8000 / BURST_MBPS))
        );
        let t = t + Duration::from_millis(3);
        assert_eq!(pace.deadline(t, 65519), None);
        assert_eq!(pace.deadline(t, 100), None);
        assert_eq!(pace.deadline(t, 65519), None);
        assert!(pace.deadline(t, 65519).is_some());
        assert!(pace.deadline(t + Duration::from_millis(2), 65519).is_none());
    }

    #[test]
    fn a_quiet_sample_cancels_both_the_pending_block_and_the_rtt_history() {
        let now = Instant::now();
        let mut pace = steady(now);
        let t = now + INTERVAL * 3;
        pace.deadline(t - Duration::from_micros(1), 65519);
        assert!(pace.next.is_some());
        pace.sample(t, 4_005_000, 150, 4000);
        assert!(pace.next.is_none());
        assert!(pace.active_until.is_none());
        pace.sample(t + INTERVAL, 6_005_000, 150, 4000);
        assert!(pace.active_until.is_none());
        pace.sample(t + INTERVAL * 2, 8_005_000, 150, 4000);
        assert!(pace.active_until.is_some());
    }

    #[test]
    fn disable_on_idle_counter_reset_or_sustained_recovery() {
        let now = Instant::now();
        for (ticks, count) in [(3, 8), (9, 24_000_000)] {
            let mut pace = steady(now);
            pace.sample(now + INTERVAL * ticks, count, 151, 5000);
            assert!(pace.active_until.is_none());
        }
        let mut pace = steady(now);
        for i in 3..=30 {
            let t = now + INTERVAL * i;
            pace.sample(
                t,
                u64::from(i) * 2_000_000,
                130,
                if i < 6 { 2300 } else { 900 },
            );
            pace.deadline(t, 32000);
            assert_eq!(pace.deadline(t, 32000).is_some(), i < 21);
        }
    }
}
