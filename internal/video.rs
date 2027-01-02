use crate::wire::*;
use anyhow::{ensure, Result};
use std::time::{Duration, Instant};
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub id: u32,
    pub size: usize,
    pub w: u16,
    pub h: u16,
    pub key: bool,
    pub hevc: bool,
    pub high_refresh: bool,
    pub rate: u8,
}
impl Meta {
    pub fn fps(&self) -> i32 {
        if self.high_refresh {
            120
        } else {
            60
        }
    }
    pub fn pack(&self) -> [u8; 14] {
        let mut h = [0; 14];
        h[..4].copy_from_slice(&self.id.to_be_bytes());
        h[4..8].copy_from_slice(&(self.size as u32).to_be_bytes());
        h[8..10].copy_from_slice(&self.w.to_be_bytes());
        h[10..12].copy_from_slice(&self.h.to_be_bytes());
        h[12] = self.key as u8 | ((self.hevc as u8) << 1) | ((self.high_refresh as u8) << 2);
        h[13] = self.rate;
        h
    }
    pub fn parse(h: &[u8]) -> Result<Self> {
        ensure!(h.len() >= 14, "short video header");
        let m = Self {
            id: be32(h),
            size: be32(&h[4..]) as usize,
            w: be16(&h[8..]),
            h: be16(&h[10..]),
            key: h[12] & 1 != 0,
            high_refresh: h[12] & 4 != 0,
            hevc: h[12] & 2 != 0,
            rate: h[13],
        };
        ensure!(
            m.id != 0
                && (1..=MAX_FRAME).contains(&m.size)
                && (1..=16384).contains(&m.w)
                && (1..=16384).contains(&m.h),
            "bad video"
        );
        Ok(m)
    }
}
pub struct Frame {
    pub m: Meta,
    pub data: Vec<u8>,
    pub arrived: Instant,
}
pub struct Assembly {
    pub frame: Frame,
    seen: Vec<bool>,
    left: usize,
    pub asked: bool,
}
impl Assembly {
    #[cfg(win_d3d11)]
    pub fn intact_udp(&self) -> bool {
        !self.seen.is_empty() && self.left == 0 && !self.asked
    }
    pub fn complete(m: Meta, data: Vec<u8>) -> Self {
        Self {
            frame: Frame {
                m,
                data,
                arrived: Instant::now(),
            },
            seen: vec![],
            left: 0,
            asked: false,
        }
    }
    pub fn new(m: Meta) -> Self {
        let n = m.size.div_ceil(CHUNK);
        Self {
            frame: Frame {
                m,
                data: vec![0; m.size],
                arrived: Instant::now(),
            },
            seen: vec![false; n],
            left: n,
            asked: false,
        }
    }
    pub fn add(&mut self, i: u16, data: &[u8]) {
        if i >= crate::parity::PARITY {
            if self.left != 0
                && crate::parity::recover(
                    &mut self.frame.data,
                    &mut self.seen,
                    usize::from(i - crate::parity::PARITY),
                    data,
                )
            {
                self.left -= 1;
            }
            return;
        }
        let j = i as usize;
        let start = j * CHUNK;
        if j >= self.seen.len()
            || self.seen[j]
            || data.len() != CHUNK.min(self.frame.data.len() - start)
        {
            return;
        }
        self.frame.data[start..start + data.len()].copy_from_slice(data);
        self.seen[j] = true;
        self.left -= 1;
    }
    pub fn done(&self) -> bool {
        self.left == 0
    }
    // 可靠通知已到却没有任何数据分片时，给主机下一轮发送留出时间。
    // 只提前发一批可覆盖的请求，大帧或已开始到达的帧保留原乱序余量。
    pub fn expedite_repair(&self, elapsed: Duration) -> bool {
        elapsed >= Duration::from_millis(10)
            && (1..=256).contains(&self.left)
            && self.left == self.seen.len()
    }
    pub fn missing(&self) -> Vec<u16> {
        self.seen
            .iter()
            .enumerate()
            .filter_map(|(i, &v)| (!v).then_some(i as u16))
            .collect()
    }
}
#[derive(Default, Debug, PartialEq, Clone, Copy)]
pub struct Rows(
    pub usize,
    pub usize,
    pub usize,
    pub usize,
    pub usize,
    pub bool,
);
impl Rows {
    pub fn moves(self, w: usize, h: usize) -> Vec<[usize; 5]> {
        let Self(l, t, r, b, s, bands) = self;
        let rects = [
            [0, 0, w, t, 0],
            [0, b, w, h - b, b],
            [0, t, l, b - t, t],
            [r, t, w - r, b - t, t],
            [l, t + s, r - l, b - t - s, t],
            [l, t, r - l, s, b - s],
        ]
        .into_iter()
        .filter(|a| a[2] > 0 && a[3] > 0);
        if !bands {
            return rects.collect();
        }
        // Each entry is a single Metal blit. Undo both permutations directly
        // from the decoder surface, including wraparound inside one band.
        let mut moves = Vec::with_capacity(24);
        for [x, y, width, height, to] in rects {
            for i in 0..5 {
                let left = x.max(i * w / 5);
                let right = (x + width).min((i + 1) * w / 5);
                if left >= right {
                    continue;
                }
                let src = (y + i * h / 5) % h;
                let n = height.min(h - src);
                moves.push([left, src, right - left, n, to]);
                if n < height {
                    moves.push([left, 0, right - left, height - n, to + n]);
                }
            }
        }
        moves
    }
}
#[derive(Default)]
pub struct Parser {
    pub params: [Vec<u8>; 3],
    pub hevc: bool,
}
impl Parser {
    // Convert Annex B to four-byte length prefixed CoreMedia access units.
    pub fn parse(&mut self, f: &Frame) -> Result<(Vec<u8>, Option<Rows>)> {
        self.scan(f, true)
    }
    // FFmpeg consumes the original Annex B packet. Validate the same metadata
    // without constructing a second copy of the compressed picture.
    pub fn rows(&mut self, f: &Frame) -> Result<Option<Rows>> {
        self.scan(f, false).map(|(_, rows)| rows)
    }
    fn scan(&mut self, f: &Frame, convert: bool) -> Result<(Vec<u8>, Option<Rows>)> {
        if self.hevc != f.m.hevc {
            self.params = Default::default();
            self.hevc = f.m.hevc
        }
        let d = &f.data;
        let mut result = Vec::with_capacity(if convert { d.len() + 64 } else { 0 });
        let mut picture = false;
        let mut row = None;
        let mut it = memchr::memmem::find_iter(d, &[0, 0, 1]).peekable();
        while let Some(p) = it.next() {
            let mut end = it.peek().copied().unwrap_or(d.len());
            if end < d.len() && end > p + 3 && d[end - 1] == 0 {
                end -= 1
            }
            let nal = &d[p + 3..end];
            if nal.len() < 2 {
                continue;
            }
            let k = if self.hevc {
                (nal[0] >> 1) & 63
            } else {
                nal[0] & 31
            };
            let param = if self.hevc {
                (32..=34).contains(&k).then(|| k - 32)
            } else {
                (7..=8).contains(&k).then(|| k - 6)
            };
            if let Some(index) = param {
                ensure!(nal.len() < 65536, "bad parameter");
                self.params[index as usize] = nal.to_vec();
                continue;
            }
            let bands = nal.get(4..20) == Some(b"x870-row-shift02");
            if self.hevc && k == 40 && (bands || nal.get(4..20) == Some(b"x870-row-shift01")) {
                ensure!(
                    row.is_none()
                        && nal.len() == 31
                        && nal[..4] == [80, 1, 5, 26]
                        && nal[30] == 128
                        && nal[20..30].iter().all(|&v| v >= 128),
                    "bad scroll"
                );
                let val = |i: usize| (((nal[i] & 127) as usize) << 7) | (nal[i + 1] & 127) as usize;
                let mut r = Rows(val(20), val(22), val(24), val(26), val(28), bands);
                if bands {
                    ensure!(f.m.w % 10 == 0 && f.m.h % 10 == 0, "invalid band geometry");
                    if r == Rows(0, 0, 0, 0, 0, true) {
                        r = Rows(0, 0, f.m.w as usize, f.m.h as usize, 0, true);
                    }
                }
                let Rows(l, t, x, b, s, _) = r;
                ensure!(
                    l < x
                        && t < b
                        && x <= f.m.w as usize
                        && b <= f.m.h as usize
                        && (bands || s > 0)
                        && s < b - t
                        && (l | t | x | b | s) & 1 == 0,
                    "invalid shift"
                );
                row = Some(r);
                continue;
            }
            if (self.hevc && k <= 31) || (!self.hevc && (1..=5).contains(&k)) {
                picture = true;
                if !convert {
                    continue;
                }
                result.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                result.extend_from_slice(nal)
            }
        }
        ensure!(
            picture
                && !self.params[1].is_empty()
                && !self.params[2].is_empty()
                && (!self.hevc || !self.params[0].is_empty()),
            "missing video parameters"
        );
        Ok((result, row))
    }
}
pub struct Cadence {
    period: Duration,
    last: Option<Instant>,
    base: Option<Instant>,
    phase: [i64; 96],
    n: usize,
    offset: i64,
}
impl Default for Cadence {
    fn default() -> Self {
        Self {
            period: Self::PERIOD,
            last: None,
            base: None,
            phase: [0; 96],
            n: 0,
            offset: 0,
        }
    }
}
impl Cadence {
    const PERIOD: Duration = Duration::from_nanos(16_666_667);

    pub fn set_refresh(&mut self, high: bool) {
        let period = if high {
            Duration::from_nanos(8_333_333)
        } else {
            Self::PERIOD
        };
        if self.period != period {
            *self = Self {
                period,
                ..Self::default()
            };
        }
    }

    // Keep the presentation timeline independent of wake-up and enqueue jitter.
    // The phase samples are completion times, never the previous presentation.
    pub fn deadline(&mut self, arrived: Instant, ready: Instant, reset: bool) -> Instant {
        let last = self.last.replace(arrived);
        let base = self.base.map_or(ready, |t| t + self.period);
        let phase = ready.saturating_duration_since(base).as_micros() as i64
            - base.saturating_duration_since(ready).as_micros() as i64;
        if reset
            || last.is_none_or(|t| arrived.duration_since(t) > self.period * 3)
            || (phase - self.offset).abs() > 40_000
            || ready.duration_since(arrived) > self.period * 2
        {
            self.base = Some(ready);
            self.n = 0;
            self.offset = 0;
            return ready;
        }
        self.base = Some(base);
        self.phase[self.n % self.phase.len()] = phase;
        self.n += 1;
        let mut samples = self.phase;
        let a = &mut samples[..self.n.min(self.phase.len())];
        a.sort_unstable();
        let baseline = a[a.len() / 2];
        // A missed capture moves subsequent frames forward by an entire tick.
        // Use the short median to follow this step without waiting for half
        // the long history to turn over. One isolated stall cannot move it.
        let recent = if self.n >= 8 {
            let mut r =
                std::array::from_fn::<_, 8, _>(|i| self.phase[(self.n - 1 - i) % self.phase.len()]);
            r.sort_unstable();
            r[3]
        } else {
            baseline
        };
        let median = baseline.max(recent);
        // A pair of nearly one-tick delays in the rolling window signals
        // batched delivery. Keep the existing hard age limit and don't
        // increase the steady-state hold for one isolated late frame.
        let batched = a.len() >= 24 && a[a.len() - 2] - median > 11_500;
        let cap = if self.period == Self::PERIOD {
            if batched { 18_000 } else { 15_000 }
        } else {
            7_500
        };
        let target = (a[a.len() - 1] + 1200).min(median + cap);
        if self.n == 1 {
            self.offset = phase;
            return ready;
        }
        self.offset = (self.offset + (target - self.offset).clamp(-150, 85))
            .max(phase)
            .min(median + cap + 1000);
        // Recover promptly when a previously expensive scene gets cheaper.
        let limit = recent + cap;
        if self.n >= 8 && self.offset > limit {
            self.offset = limit.max(self.offset - 900);
        }
        let deadline = if self.offset >= 0 {
            base + Duration::from_micros(self.offset as u64)
        } else {
            base - Duration::from_micros(self.offset.unsigned_abs())
        };
        deadline.min(arrived + self.period * 192 / 100).max(ready)
    }
}
#[test]
fn reorder() {
    let mut a = Assembly::new(Meta {
        high_refresh: false,
        id: 3,
        size: CHUNK + 1,
        w: 100,
        h: 100,
        key: true,
        hevc: true,
        rate: 50,
    });
    a.add(1, &[9]);
    a.add(1, &[8]);
    a.add(0, &[5]);
    assert_eq!(a.missing(), [0]);
    a.add(0, &[0; CHUNK]);
    assert!(a.done());
    assert_eq!(a.frame.data[CHUNK], 9);
    let mut meta = a.frame.m;
    meta.size = 272 * CHUNK + 1;
    let mut big = Assembly::new(meta);
    let missing = big.missing();
    assert_eq!(
        missing.chunks(256).map(|v| v.len()).collect::<Vec<_>>(),
        [256, 17]
    );
    for index in missing {
        let n = if index == 272 { 1 } else { CHUNK };
        big.add(index, &[0; CHUNK][..n]);
    }
    assert!(big.done());
}
#[test]
fn row_map() {
    let mut area = 0;
    for [_, _, w, h, _] in Rows(10, 12, 200, 210, 20, false).moves(400, 300) {
        area += w * h
    }
    assert_eq!(area, 120000)
}
#[test]
fn only_one_wholly_missing_batch_can_request_early_repair() {
    let mut m = Meta::parse(&[0, 0, 0, 1, 0, 0, 0, 32, 0, 16, 0, 16, 0, 75]).unwrap();
    let due = Duration::from_millis(10);
    m.size = CHUNK * 256;
    let mut a = Assembly::new(m);
    assert!(!a.expedite_repair(due - Duration::from_micros(1)));
    assert!(a.expedite_repair(due));
    a.add(10, &[1; CHUNK]);
    assert!(!a.expedite_repair(due));
    m.size += 1;
    assert!(!Assembly::new(m).expedite_repair(due));
    assert!(!Assembly::complete(m, vec![0; m.size]).expedite_repair(due));
}
#[test]
fn both_codecs() {
    let mut parser = Parser::default();
    for hevc in [true, false] {
        let mut data = Vec::new();
        let nals = if hevc {
            vec![64, 66, 68, 38]
        } else {
            vec![103, 104, 101]
        };
        for k in nals {
            data.extend_from_slice(&[0, 0, 0, 1, k, 1, 8])
        }
        if hevc {
            data.extend_from_slice(b"\0\0\0\x01\x50\x01\x05\x1ax870-row-shift01");
            data.extend_from_slice(&[128, 128, 128, 128, 128, 228, 128, 228, 128, 130, 128])
        }
        let f = Frame {
            m: Meta {
                high_refresh: false,
                id: 1,
                size: data.len(),
                key: true,
                w: 100,
                h: 100,
                rate: 75,
                hevc,
            },
            data,
            arrived: Instant::now(),
        };
        let (n, r) = parser.parse(&f).unwrap();
        assert_eq!(n.len(), 7);
        assert_eq!(Parser::default().rows(&f).unwrap(), r);
        assert_eq!(r, hevc.then_some(Rows(0, 0, 100, 100, 2, false)));
    }
}

#[test]
fn band_inverse() {
    for (w, h) in [(3840usize, 2160usize), (2160, 3840)] {
        for (l, t, r, b, s) in [
            (0, 0, w, h, 0),
            (0, 0, w, h, h - 2),
            (52, 30, w - 52, h - 64, 730),
            (100, 256, 430, 996, 40),
        ] {
            let mut covered = vec![false; w * h / 4];
            for [x, src, width, height, dst] in Rows(l, t, r, b, s, true).moves(w, h) {
                assert_eq!((x | src | width | height | dst) & 1, 0);
                assert!(src + height <= h && dst + height <= h && x + width <= w);
                for y in (dst..dst + height).step_by(2) {
                    for j in (x..x + width).step_by(2) {
                        let row = if (l..r).contains(&j) && (t..b).contains(&y) {
                            t + (y - t + s) % (b - t)
                        } else {
                            y
                        };
                        assert_eq!(src + y - dst, (row + j / (w / 5) * (h / 5)) % h);
                        let index = y / 2 * (w / 2) + j / 2;
                        assert!(!covered[index]);
                        covered[index] = true;
                    }
                }
            }
            assert!(covered.into_iter().all(|v| v));
        }
    }
}

#[test]
fn cadence_tracks_short_jitter_without_accumulating_latency() {
    let mut cadence = Cadence::default();
    let origin = Instant::now();
    let mut last = origin;
    for i in 0..600 {
        let jitter = [0, 2800, 500, 3500, 800][i as usize % 5];
        let arrived = origin + Cadence::PERIOD * i + Duration::from_micros(jitter);
        let ready = arrived + Duration::from_millis(5);
        let due = cadence.deadline(arrived, ready, i == 0);
        assert!(due >= ready && due <= arrived + Duration::from_millis(12));
        if i > 100 {
            assert!(due.duration_since(last).abs_diff(Cadence::PERIOD) < Duration::from_micros(2));
        }
        last = due;
    }
    let next = last + Duration::from_secs(1);
    assert_eq!(cadence.deadline(next, next, false), next);
    let cut = next + Duration::from_millis(8);
    assert_eq!(cadence.deadline(cut, cut, true), cut);
}

#[test]
fn cadence_does_not_hold_stale_images() {
    let mut cadence = Cadence::default();
    let t = Instant::now();
    cadence.deadline(t, t, true);
    let ready = t + Duration::from_millis(80);
    assert_eq!(cadence.deadline(t, ready, false), ready);
    for i in 1..200 {
        let arrived =
            ready + Cadence::PERIOD * i - Duration::from_millis(if i % 5 == 0 { 14 } else { 0 });
        let finish = arrived + Duration::from_millis(if i % 7 == 0 { 22 } else { 5 });
        let due = cadence.deadline(arrived, finish, false);
        assert!(due >= finish && due <= arrived + Duration::from_millis(32));
    }
}

#[test]
fn recover_from_two_missing_capture_ticks() {
    let mut c = Cadence::default();
    let start = Instant::now();
    let mut last = start;
    for i in 0..150 {
        let shift = if i >= 100 { 2 } else { 0 };
        let t = start + Cadence::PERIOD * (i + shift);
        let ready = t + Duration::from_millis(if i % 2 == 0 { 4 } else { 8 });
        let due = c.deadline(t, ready, false);
        if i >= 110 {
            assert!(
                due.duration_since(last).abs_diff(Cadence::PERIOD) < Duration::from_micros(200)
            );
        }
        last = due;
    }
}

#[test]
fn negotiated_refresh_carries_through_video_header_and_pacer() {
    let mut clock = Cadence::default();
    let mut at = Instant::now();
    for high in [false, true, false] {
        let m = Meta {
            id: 1,
            size: 123,
            w: 3840,
            h: 2160,
            key: true,
            hevc: true,
            rate: 75,
            high_refresh: high,
        };
        let parsed = Meta::parse(&m.pack()).unwrap();
        assert_eq!(parsed.high_refresh, high);
        assert!(parsed.key && parsed.hevc);
        let interval = Duration::from_nanos(if high { 8_333_333 } else { 16_666_667 });
        let mut previous = None;
        for i in 0..240 {
            clock.set_refresh(parsed.high_refresh);
            let due = clock.deadline(at, at, false);
            if let Some(last) = previous {
                if i > 30 {
                    assert!(due.duration_since(last).abs_diff(interval) < Duration::from_micros(2));
                }
            } else {
                assert_eq!(due, at);
            }
            previous = Some(due);
            at += interval;
        }
    }
}

#[test]
fn cadence_smooths_batched_delivery_and_releases_extra_hold() {
    let origin = Instant::now();
    let mut clock = Cadence::default();
    let mut prev = origin;
    for i in 0..600 {
        let delay = if i < 360 && i % 20 == 12 { 16500 } else { 0 };
        let arrived = origin + Cadence::PERIOD * i + Duration::from_micros(delay);
        let ready = arrived + Duration::from_millis(3);
        let due = clock.deadline(arrived, ready, i == 0);
        assert!(due >= ready && due <= arrived + Duration::from_millis(32));
        if (120..360).contains(&i) {
            assert!(due.duration_since(prev).abs_diff(Cadence::PERIOD) <= Duration::from_micros(100));
        }
        prev = due;
    }
    assert!(prev.duration_since(origin + Cadence::PERIOD * 599) < Duration::from_millis(6));
}
