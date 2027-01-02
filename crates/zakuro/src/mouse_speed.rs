use std::time::Instant;

#[derive(Default)]
pub(super) struct MouseSpeed {
    last: Option<Instant>,
    recent_counts: f32,
}

impl MouseSpeed {
    pub(super) fn gain(&mut self, counts: f32, now: Instant) -> f32 {
        // Decay distance over 12 ms so batched events don't produce spikes from
        // dividing by tiny delivery intervals. Apply movement without buffering it.
        const WINDOW_MS: f32 = 12.0;
        if let Some(last) = self.last {
            let elapsed_ms = now.duration_since(last).as_secs_f32() * 1000.0;
            self.recent_counts *= (-elapsed_ms / WINDOW_MS).exp();
        }
        self.last = Some(now);
        // Estimate speed halfway through this report to reduce polling-rate bias.
        let speed = (self.recent_counts + counts * 0.5) / WINDOW_MS;
        self.recent_counts += counts;
        // Keep fine aim linear below 2 counts/ms and cap fast swipes at 2x.
        1.0 + ((speed - 2.0) / 6.0).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn slow_fast_and_idle() {
        let mut speed = MouseSpeed::default();
        let start = Instant::now();
        for tick in 0..100 {
            assert_eq!(speed.gain(1.0, start + Duration::from_millis(tick)), 1.0);
        }
        let swipe = start + Duration::from_millis(100);
        assert!(speed.gain(60.0, swipe) > 1.0);
        assert_eq!(speed.gain(120.0, swipe), 2.0);
        assert_eq!(speed.gain(1.0, swipe + Duration::from_millis(200)), 1.0);
    }
}
