//! Wall-clock constant-frame-rate pacing.
//!
//! Capture backends are variable-rate (Windows Graphics Capture only fires on
//! screen change, ScreenCaptureKit skips idle frames), but FFmpeg is fed raw
//! video at a fixed `-framerate`. The pacer tells the encode loop how many
//! times to write the most recent frame so the output length tracks real
//! (un-paused) time: drop when ahead, duplicate when behind.
//!
//! It uses its own monotonic clock rather than scap's `display_time`, whose
//! units differ per platform.

use std::time::{Duration, Instant};

/// Monotonic clock that excludes paused time. Shared by the pacer (video
/// timeline) and the recorder (elapsed time shown in the UI).
#[derive(Clone, Copy, Debug)]
pub struct ActiveClock {
    start: Instant,
    paused_total: Duration,
    paused_at: Option<Instant>,
}

impl ActiveClock {
    pub fn new() -> Self {
        Self::new_at(Instant::now())
    }

    pub fn new_at(start: Instant) -> Self {
        Self {
            start,
            paused_total: Duration::ZERO,
            paused_at: None,
        }
    }

    pub fn start(&self) -> Instant {
        self.start
    }

    pub fn is_paused(&self) -> bool {
        self.paused_at.is_some()
    }

    pub fn pause(&mut self) {
        self.pause_at(Instant::now());
    }

    pub fn resume(&mut self) {
        self.resume_at(Instant::now());
    }

    /// Un-paused time since start.
    pub fn elapsed(&self) -> Duration {
        self.elapsed_at(Instant::now())
    }

    pub fn pause_at(&mut self, now: Instant) {
        if self.paused_at.is_none() {
            self.paused_at = Some(now);
        }
    }

    pub fn resume_at(&mut self, now: Instant) {
        if let Some(at) = self.paused_at.take() {
            self.paused_total += now.saturating_duration_since(at);
        }
    }

    pub fn elapsed_at(&self, now: Instant) -> Duration {
        // While paused, the clock is frozen at the moment of pausing.
        let now = self.paused_at.unwrap_or(now);
        now.saturating_duration_since(self.start)
            .saturating_sub(self.paused_total)
    }
}

impl Default for ActiveClock {
    fn default() -> Self {
        Self::new()
    }
}

pub struct FramePacer {
    fps: u32,
    clock: ActiveClock,
    frames_written: u64,
}

impl FramePacer {
    pub fn new(fps: u32) -> Self {
        Self::new_at(fps, Instant::now())
    }

    fn new_at(fps: u32, start: Instant) -> Self {
        Self {
            fps: fps.max(1),
            clock: ActiveClock::new_at(start),
            frames_written: 0,
        }
    }

    /// The instant the output timeline starts (t = 0 of the video).
    pub fn start(&self) -> Instant {
        self.clock.start()
    }

    pub fn pause(&mut self) {
        self.clock.pause();
    }

    pub fn resume(&mut self) {
        self.clock.resume();
    }

    /// Number of times the *latest* frame should be written so output ≈ wall clock.
    /// 0 = drop (ahead of schedule), 1 = normal, >1 = duplicate to fill a gap.
    /// The returned slots are counted as written.
    pub fn slots_for_now(&mut self) -> u64 {
        self.slots_at(Instant::now())
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    /// Length of the video written so far (`frames_written / fps`).
    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.frames_written as f64 / self.fps as f64)
    }

    #[cfg(test)]
    fn pause_at(&mut self, now: Instant) {
        self.clock.pause_at(now);
    }

    #[cfg(test)]
    fn resume_at(&mut self, now: Instant) {
        self.clock.resume_at(now);
    }

    fn slots_at(&mut self, now: Instant) -> u64 {
        if self.clock.is_paused() {
            return 0;
        }
        let elapsed_ns = self.clock.elapsed_at(now).as_nanos();
        let target = (elapsed_ns * self.fps as u128 / 1_000_000_000) as u64 + 1;
        let max_burst = 2 * self.fps as u64;
        let slots = target.saturating_sub(self.frames_written).min(max_burst);
        self.frames_written += slots;
        slots
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn first_frame_gets_one_slot() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        assert_eq!(p.slots_at(t0), 1);
        assert_eq!(p.frames_written(), 1);
    }

    #[test]
    fn steady_input_gets_one_slot_each() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        for k in 0..90u64 {
            // Slightly after each frame boundary (k / 30 s).
            let t = t0 + Duration::from_nanos(k * 1_000_000_000 / 30) + ms(1);
            assert_eq!(p.slots_at(t), 1, "frame {k}");
        }
        assert_eq!(p.frames_written(), 90);
        assert!((p.duration().as_secs_f64() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn one_second_gap_fills_thirty_slots() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        assert_eq!(p.slots_at(t0 + ms(1)), 1);
        // Nothing for 1 s, then a frame (or a timeout tick) arrives.
        assert_eq!(p.slots_at(t0 + ms(1001)), 30);
        assert_eq!(p.frames_written(), 31);
    }

    #[test]
    fn long_gap_is_capped_at_two_seconds() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        assert_eq!(p.slots_at(t0), 1);
        assert_eq!(p.slots_at(t0 + Duration::from_secs(5)), 60);
        // The remainder is reported on the following calls (self-correcting).
        assert_eq!(p.slots_at(t0 + Duration::from_secs(5)), 60);
        assert_eq!(p.slots_at(t0 + Duration::from_secs(5)), 30);
        assert_eq!(p.slots_at(t0 + Duration::from_secs(5)), 0);
    }

    #[test]
    fn paused_time_accrues_no_slots() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        assert_eq!(p.slots_at(t0 + ms(1)), 1);
        // target = floor(0.5 * 30) + 1 = 16, one already written.
        assert_eq!(p.slots_at(t0 + ms(500)), 15);
        let written = p.frames_written();

        p.pause_at(t0 + ms(500));
        assert_eq!(p.slots_at(t0 + ms(1500)), 0);
        assert_eq!(p.slots_at(t0 + ms(2499)), 0);
        p.resume_at(t0 + ms(2500));

        // Right after resuming, active time is still ~0.5 s: nothing to catch up.
        assert_eq!(p.slots_at(t0 + ms(2500)), 0);
        assert_eq!(p.frames_written(), written);

        // One more second of active time → 30 more frames, not 90.
        assert_eq!(p.slots_at(t0 + ms(3500)), 30);
    }

    #[test]
    fn faster_input_is_dropped() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(30, t0);
        assert_eq!(p.slots_at(t0), 1);
        // 120 Hz input: only every 4th frame gets a slot.
        let mut total = 0;
        for k in 1..=120u64 {
            total += p.slots_at(t0 + Duration::from_nanos(k * 1_000_000_000 / 120));
        }
        assert_eq!(total, 30);
        assert_eq!(p.slots_at(t0 + ms(1000)), 0);
    }

    #[test]
    fn active_clock_excludes_paused_time() {
        let t0 = Instant::now();
        let mut c = ActiveClock::new_at(t0);
        assert_eq!(c.elapsed_at(t0 + ms(1000)), ms(1000));
        c.pause_at(t0 + ms(1000));
        // Frozen while paused.
        assert_eq!(c.elapsed_at(t0 + ms(6000)), ms(1000));
        c.resume_at(t0 + ms(6000));
        // Continues from where it paused, not from zero.
        assert_eq!(c.elapsed_at(t0 + ms(6500)), ms(1500));
    }

    #[test]
    fn zero_fps_is_clamped() {
        let t0 = Instant::now();
        let mut p = FramePacer::new_at(0, t0);
        assert_eq!(p.slots_at(t0), 1);
        assert_eq!(p.duration(), Duration::from_secs(1));
    }
}
