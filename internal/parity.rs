// SPDX-License-Identifier: GPL-3.0-or-later
//! 为快速桌面链路提供小范围丢包恢复。所有原始包和修复包
//! 都通过已有的认证数据报通道传输。
use crate::wire::CHUNK;
use std::time::{Duration, Instant};

// 小于门槛的画面不用于判定链路能否承载高速大帧。
pub const SUBSTANTIAL_BYTES: usize = 24 * 1024;

// 用完整帧回执评估实际视频链路。小幅鼠标更新
// 或单次低延迟探测均不足以开启最高速率。
#[derive(Default)]
pub struct Delivery {
    recent: Option<Instant>,
    progress: Option<Instant>,
    prompt: u8,
    local: u8,
    substantial: u8,
}

impl Delivery {
    pub fn observe(&mut self, at: Instant, residual: Duration, size: usize) {
        if self
            .recent
            .is_some_and(|last| at.saturating_duration_since(last) > Duration::from_secs(1))
            && !self.ready(at)
        {
            *self = Self::default();
        }
        self.recent = Some(at);
        self.progress = None;
        let us = residual.as_micros();
        if us > 24_000 {
            *self = Self::default();
            return;
        }
        if us < 9_000 {
            self.prompt = self.prompt.saturating_add(1).min(24);
            self.substantial = (self.substantial + u8::from(size >= SUBSTANTIAL_BYTES)).min(8);
        } else {
            self.prompt = self.prompt.saturating_sub(if us < 14_000 { 3 } else { 9 });
        }
        self.local = if us < 1_650 {
            (self.local + 1).min(24)
        } else {
            self.local.saturating_sub(5)
        };
    }

    // 可靠回执迟到时，已达标的双路局域网可凭新整帧的 UDP 反馈短暂保持速度。
    // 不更新可靠回执时间，也不累计提速额度。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn confirm_progress(&mut self, now: Instant, bytes: usize) {
        if self.local >= 8 && bytes >= SUBSTANTIAL_BYTES && self.ready(now) {
            self.progress = Some(now);
        }
    }

    pub fn ready(&self, now: Instant) -> bool {
        self.prompt >= 8
            && self.substantial >= 3
            && self.recent.is_some_and(|last| {
                let age = now.saturating_duration_since(last);
                age < Duration::from_secs(1)
                    || (age < Duration::from_secs(2)
                        && self.progress.is_some_and(|t| {
                            now.saturating_duration_since(t) < Duration::from_millis(50)
                        }))
            })
    }

    pub fn rate(&self, budget: u8, bytes: usize) -> u64 {
        let rate = u64::from(budget);
        match (self.local >= 8, bytes > 512 * 1024) {
            (true, true) => (rate * 12).min(960),
            (true, false) => (rate * 7).min(660),
            (false, true) => (rate * 6).min(480),
            (false, false) => (rate * 4).min(340),
        }
    }
    pub fn repair_requested(&mut self) {
        self.progress = None;
        self.local = 0;
        self.prompt = self.prompt.saturating_sub(6);
    }
}

// 支持此格式的接收端在空探测包里携带该索引。
// 旧发送端忽略索引，继续使用原有的包布局。
pub const PROBE: u16 = 0x4c31;
pub const PARITY: u16 = 0x8000;
pub const HEADER: u16 = u16::MAX;
pub const MAX_FRAME: usize = 2 * 1024 * 1024;
pub const EARLY_LIMIT: usize = 2304;
const GROUP: usize = 8;

pub fn in_flight(tail: u32, id: u32, elapsed: Duration) -> bool {
    tail != 0 && tail < id && elapsed < Duration::from_micros(16_667)
}

/// 在帧尾发送一份经认证的精简通知副本。
/// 即使可靠流正在重传，接收端也可先显示已收齐的画面。
/// 可靠流仍需按原顺序逐字节核实每条通知。
#[derive(Default)]
pub struct Headers(std::collections::VecDeque<[u8; 14]>);

impl Headers {
    pub fn preview(&mut self, latest: u32, id: u32, bytes: &[u8]) -> bool {
        if self.0.len() >= 64 || latest.checked_add(1) != Some(id) || bytes.len() != 14 {
            return false;
        }
        let Ok(m) = crate::video::Meta::parse(bytes) else {
            return false;
        };
        if m.id != id || m.size > MAX_FRAME {
            return false;
        }
        self.0.push_back(bytes.try_into().unwrap());
        true
    }

    pub fn confirm(&mut self, announced: bool, bytes: &[u8]) -> anyhow::Result<bool> {
        let Some(first) = self.0.front() else {
            return Ok(false);
        };
        anyhow::ensure!(announced && first == bytes, "视频帧头不一致");
        self.0.pop_front();
        Ok(true)
    }
}

pub fn stripes(packets: usize) -> usize {
    if packets < 4 {
        0
    } else {
        packets.div_ceil(GROUP)
    }
}
fn xor(dst: &mut [u8; CHUNK], src: &[u8]) {
    for (out, &v) in dst.iter_mut().zip(src) {
        *out ^= v;
    }
}

/// 将相邻分片交错分组，每个校验包最多保护八个分片，
/// 仅最后一个长度不足的分片补零。
pub fn encode(bytes: &[u8], stripe: usize, count: usize) -> [u8; CHUNK] {
    let mut out = [0; CHUNK];
    for chunk in bytes.chunks(CHUNK).skip(stripe).step_by(count) {
        xor(&mut out, chunk);
    }
    out
}

/// 无法恢复的组仍走普通选择性重传。禁止用不完整的组填补空缺，
/// 也不接受长度不符合约定的尾分片。
pub fn recover(bytes: &mut [u8], seen: &mut [bool], stripe: usize, packet: &[u8]) -> bool {
    let count = stripes(seen.len());
    if stripe >= count || packet.len() != CHUNK || seen.len() != bytes.len().div_ceil(CHUNK) {
        return false;
    }
    let mut missing = (stripe..seen.len()).step_by(count).filter(|&i| !seen[i]);
    let Some(index) = missing.next() else {
        return false;
    };
    if missing.next().is_some() {
        return false;
    }
    let mut out = [0; CHUNK];
    out.copy_from_slice(packet);
    for i in (stripe..seen.len()).step_by(count) {
        if i != index {
            xor(
                &mut out,
                &bytes[i * CHUNK..((i + 1) * CHUNK).min(bytes.len())],
            );
        }
    }
    let start = index * CHUNK;
    let len = CHUNK.min(bytes.len() - start);
    if out[len..].iter().any(|&v| v != 0) {
        return false;
    }
    bytes[start..start + len].copy_from_slice(&out[..len]);
    seen[index] = true;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_progress_carries_only_an_already_fast_stream_for_one_more_second() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut d = Delivery::default();
        for _ in 0..20 {
            d.confirm_progress(t, 400_000);
        }
        assert!(!d.ready(t));
        for _ in 0..8 {
            d.observe(t, Duration::from_millis(1), 400_000);
        }
        d.confirm_progress(at(995), SUBSTANTIAL_BYTES - 1);
        assert!(!d.ready(at(1000)));
        d.confirm_progress(at(999), SUBSTANTIAL_BYTES);
        assert!(d.ready(at(1048)));
        assert!(!d.ready(at(1049)));
        for ms in (1039..2000).step_by(40) {
            d.confirm_progress(at(ms), 400_000);
        }
        assert!(d.ready(at(1999)));
        assert!(!d.ready(at(2000)));
        d.confirm_progress(at(2000), 400_000);
        assert!(!d.ready(at(2001)));
        d.observe(at(2010), Duration::from_millis(1), 400_000);
        assert!(!d.ready(at(2010)));
    }

    #[test]
    fn progress_resumes_on_a_fresh_ack_but_stops_on_gaps_repairs_or_slow_receipts() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let live = || {
            let mut d = Delivery::default();
            for _ in 0..24 {
                d.observe(t, Duration::from_micros(400), 400_000);
            }
            d.confirm_progress(at(980), 400_000);
            d
        };
        let mut d = live();
        d.observe(at(1010), Duration::from_micros(400), 400_000);
        assert!(d.ready(at(2000)));
        assert!(!d.ready(at(2010)));
        let mut d = live();
        d.confirm_progress(at(1030), 400_000);
        assert!(!d.ready(at(1031)));
        let mut d = live();
        d.repair_requested();
        assert!(!d.ready(at(1010)));
        let mut d = live();
        d.observe(at(1010), Duration::from_millis(26), 400_000);
        assert!(!d.ready(at(1011)));
    }

    #[test]
    fn progress_does_not_extend_a_slower_path() {
        let t = Instant::now();
        let mut d = Delivery::default();
        for _ in 0..16 {
            d.observe(t, Duration::from_millis(4), 400_000);
        }
        assert!(d.ready(t));
        d.confirm_progress(t + Duration::from_millis(999), 400_000);
        assert!(!d.ready(t + Duration::from_secs(1)));
    }

    #[test]
    fn slower_datagrams_get_bounded_reorder_time_only_on_a_supported_path() {
        let d = Duration::from_millis(4);
        assert!(!in_flight(0, 8, d));
        assert!(in_flight(7, 8, d));
        assert!(!in_flight(8, 8, d));
        assert!(!in_flight(9, 8, d));
        assert!(!in_flight(7, 8, Duration::from_micros(16_667)));
    }
    #[test]
    fn rate_follows_full_frame_receipts_and_expires() {
        let mut d = Delivery::default();
        let t = Instant::now();
        for _ in 0..40 {
            d.observe(t, Duration::from_micros(250), 180);
        }
        assert!(!d.ready(t));
        for _ in 0..12 {
            d.observe(t, Duration::from_millis(4), 102400);
        }
        assert!(d.ready(t));
        let medium = d.rate(75, 160000);
        for _ in 0..12 {
            d.observe(t, Duration::from_micros(500), 102400);
        }
        assert!(d.ready(t) && d.rate(75, 160000) > medium);
        assert!(!d.ready(t + Duration::from_secs(2)));
        d.observe(t, Duration::from_millis(26), 200000);
        assert!(!d.ready(t));
        for _ in 0..12 {
            d.observe(t, Duration::from_millis(3), 102400);
        }
        assert!(d.ready(t));
        for _ in 0..3 {
            d.observe(t, Duration::from_millis(17), 102400);
        }
        assert!(!d.ready(t));
    }
    #[test]
    fn stream_confirms_datagrams_in_sequence() {
        let mut h = Headers::default();
        let mut b = [0u8; 14];
        b[7] = 15;
        b[9] = 16;
        b[11] = 16;
        assert!(!h.confirm(false, &b).unwrap());
        for i in 1..=64u32 {
            b[..4].copy_from_slice(&i.to_be_bytes());
            assert!(!h.preview(i, i, &b));
            assert!(!h.preview(i - 1, i, &b[..12]));
            assert!(!h.preview(i, i + 1, &b));
            assert!(h.preview(i - 1, i, &b));
        }
        b[3] = 65;
        assert!(!h.preview(64, 65, &b));
        assert!(h.confirm(true, &b).is_err());
        for i in 1..=64 {
            b[3] = i;
            assert!(h.confirm(false, &b).is_err());
            assert!(h.confirm(true, &b).unwrap());
        }
        assert!(!h.confirm(true, &b).unwrap());
    }
    #[test]
    fn recovers_bursts_and_the_short_tail() {
        for bytes in [4 * CHUNK, 9 * CHUNK - 1, 111 * CHUNK + 27, MAX_FRAME] {
            let data: Vec<_> = (0..bytes).map(|i| (i * 131 + i / 217) as u8).collect();
            let n = bytes.div_ceil(CHUNK);
            let count = stripes(n);
            assert!(n + count <= EARLY_LIMIT);
            for offset in [0, n / 2, n - count] {
                let mut copy = data.clone();
                let mut seen = vec![true; n];
                copy[offset * CHUNK..((offset + count) * CHUNK).min(bytes)].fill(0);
                seen[offset..offset + count].fill(false);
                for i in 0..count {
                    let parity = encode(&data, i, count);
                    assert!(recover(&mut copy, &mut seen, i, &parity));
                    assert!(!recover(&mut copy, &mut seen, i, &parity));
                }
                assert!(copy == data && seen.iter().all(|&x| x));
            }
        }
    }
    #[test]
    fn incomplete_or_invalid_stripes_stay_missing() {
        let mut data = vec![0; CHUNK * 8 + 1];
        let mut seen = vec![true; 9];
        seen[0] = false;
        seen[8] = false;
        assert!(!recover(&mut data, &mut seen, 0, &[0; CHUNK]));
        seen[0] = true;
        assert!(!recover(&mut data, &mut seen, 0, &[1; CHUNK]));
        assert!(!recover(&mut data, &mut seen, 0, &[0; CHUNK - 1]));
        assert!(!recover(&mut data, &mut seen, 2, &[0; CHUNK]));
        assert!(!seen[8]);
    }
}
