//! Foreground transitions are coalesced. A hidden window or a pending SSH
//! reconnect must never start a second recovery loop.
use std::time::{Duration, Instant};

pub struct Watch {
    checked: Instant,
    away: Option<Instant>,
    progress: Instant,
    submitted: u64,
    rebuilt: bool,
    attempts: u32,
}
impl Watch {
    pub fn new(now: Instant) -> Self {
        Self {
            checked: now,
            away: None,
            progress: now,
            submitted: 0,
            rebuilt: false,
            attempts: 0,
        }
    }
    // A decoder may be inside a synchronous framework call. Replace it once
    // per stall, and only while the transport is still receiving frames.
    pub fn rebuild(&mut self, recent_video: bool) -> bool {
        if self.attempts >= 2 && !self.rebuilt && recent_video {
            self.rebuilt = true;
            return true;
        }
        false
    }
    pub fn due(&self, now: Instant) -> bool {
        now.duration_since(self.checked) >= Duration::from_millis(200)
    }
    pub fn tick(
        &mut self,
        now: Instant,
        foreground: bool,
        reconnecting: bool,
        submitted: u64,
    ) -> Option<&'static str> {
        let gap = now.duration_since(self.checked);
        self.checked = now;
        if self.submitted != submitted || reconnecting || submitted == 0 {
            self.submitted = submitted;
            self.progress = now;
            self.attempts = 0;
            self.rebuilt = false;
        }
        if !foreground {
            self.away.get_or_insert(now);
            return None;
        }
        let away = self
            .away
            .take()
            .map(|at| now.duration_since(at))
            .unwrap_or_default();
        if reconnecting || submitted == 0 {
            return None;
        }
        let delay = Duration::from_millis(if self.attempts < 2 { 1500 } else { 5000 });
        let reason = if away >= Duration::from_millis(750) {
            "foreground"
        } else if gap >= Duration::from_secs(2) {
            "event_loop_gap"
        } else if now.duration_since(self.progress) >= delay {
            "submission_stall"
        } else {
            return None;
        };
        self.progress = now;
        self.attempts = self.attempts.saturating_add(1);
        Some(reason)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_once_even_if_submission_continued() {
        let t = Instant::now();
        let mut w = Watch::new(t);
        let at = |ms| t + Duration::from_millis(ms);
        assert!(!w.due(at(1)));
        assert!(w.due(at(200)));
        assert_eq!(w.tick(t, true, false, 10), None);
        assert_eq!(w.tick(at(10), false, false, 11), None);
        assert_eq!(w.tick(at(300), true, false, 12), None);
        assert_eq!(w.tick(at(500), false, false, 13), None);
        assert_eq!(w.tick(at(64000), false, false, 680), None);
        assert_eq!(w.tick(at(64200), true, false, 690), Some("foreground"));
        assert_eq!(w.tick(at(64201), true, false, 690), None);
        assert_eq!(
            w.tick(at(65710), true, false, 690),
            Some("submission_stall")
        );
        assert!(!w.rebuild(false));
        assert!(w.rebuild(true));
        assert!(!w.rebuild(true));
        assert_eq!(w.tick(at(67215), true, false, 690), None);
        assert_eq!(w.tick(at(67300), true, false, 700), None);
    }
    #[test]
    fn no_refresh_during_startup_or_reconnect() {
        let t = Instant::now();
        let mut w = Watch::new(t);
        for i in 1..=3 {
            assert_eq!(w.tick(t + Duration::from_secs(i * 3), true, false, 0), None);
        }
        assert_eq!(w.tick(t + Duration::from_secs(10), false, false, 1), None);
        assert_eq!(w.tick(t + Duration::from_secs(21), true, true, 1), None);
        assert_eq!(w.tick(t + Duration::from_secs(22), true, false, 2), None);
        assert_eq!(
            w.tick(t + Duration::from_secs(27), true, false, 2),
            Some("event_loop_gap")
        );
    }
}
