//! Rolling video byte counts in millisecond buckets. The receive side samples
//! at reassembly, so an SSH frame is accounted for when its last byte arrives.
use std::time::Instant;

const WIDTH: [usize; 4] = [1, 10, 100, 1000];
const LEN: usize = 1001;

pub struct Traffic {
    label: &'static str,
    start: Instant,
    last_report: u64,
    pos: u64,
    bytes: [u64; LEN],
    sum: [u64; 4],
    peak: [u64; 4],
}

impl Traffic {
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            start: Instant::now(),
            last_report: 0,
            pos: 0,
            bytes: [0; LEN],
            sum: [0; 4],
            peak: [0; 4],
        }
    }

    pub fn add(&mut self, n: usize) {
        let ms = self.start.elapsed().as_millis() as u64;
        self.record(ms, n as u64);
        if ms - self.last_report >= 5000 {
            let rate = |i: usize| self.peak[i] as f64 * 0.008 / WIDTH[i] as f64;
            eprintln!(
                "{} peak_1ms={:.2} peak_10ms={:.2} peak_100ms={:.2} peak_1s={:.2}",
                self.label,
                rate(0),
                rate(1),
                rate(2),
                rate(3)
            );
            self.peak.fill(0);
            self.last_report = ms;
        }
    }

    fn record(&mut self, ms: u64, n: u64) {
        if ms - self.pos >= 1000 {
            self.bytes.fill(0);
            self.sum.fill(0);
            self.pos = ms;
        }
        while self.pos < ms {
            self.pos += 1;
            let at = (self.pos % LEN as u64) as usize;
            for (i, w) in WIDTH.iter().enumerate() {
                self.sum[i] -= self.bytes[(at + LEN - w) % LEN];
            }
            self.bytes[at] = 0;
        }
        self.bytes[(ms % LEN as u64) as usize] += n;
        for (peak, sum) in self.peak.iter_mut().zip(&mut self.sum) {
            *sum += n;
            *peak = (*peak).max(*sum);
        }
    }
}

#[test]
fn sliding_peaks() {
    let mut t = Traffic::new("test");
    for (ms, n) in [(0, 9), (0, 1), (9, 5), (10, 8), (100, 12), (1001, 3)] {
        t.record(ms, n);
    }
    assert_eq!(t.peak, [12, 15, 25, 35]);
    assert_eq!(t.sum, [3, 3, 3, 28]);
    t.record(2001, 1);
    assert_eq!(t.sum, [1; 4]);
}
