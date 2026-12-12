use std::time::Duration;

/// Exponential backoff with "equal jitter": the delay is uniformly spread over
/// `[ceiling/2, ceiling]`, where `ceiling = min(max, base * 2^attempt)`.
/// Half the ceiling is guaranteed (so we never hammer the venue), and the
/// other half is random (so many clients do not reconnect in lockstep).
#[derive(Debug, Clone)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    attempt: u32,
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        Self { base, max, attempt: 0 }
    }

    /// Delay for the next retry; `unit` is a random number in `[0, 1]`
    /// (injected so tests are deterministic).
    pub fn next_delay_with(&mut self, unit: f64) -> Duration {
        let unit = if unit.is_finite() { unit.clamp(0.0, 1.0) } else { 1.0 };
        let factor = 1u32.checked_shl(self.attempt.min(30)).unwrap_or(u32::MAX);
        let ceiling = self.base.saturating_mul(factor).min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        let half = ceiling / 2;
        half + half.mul_f64(unit)
    }

    pub fn next_delay(&mut self) -> Duration {
        self.next_delay_with(fastrand::f64())
    }

    /// Call after a connection proved healthy.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);

    #[test]
    fn ceiling_doubles_then_caps() {
        let mut b = Backoff::new(S, 10 * S);
        // unit = 1.0 -> delay == ceiling
        let got: Vec<_> = (0..6).map(|_| b.next_delay_with(1.0)).collect();
        assert_eq!(got, vec![S, 2 * S, 4 * S, 8 * S, 10 * S, 10 * S]);
    }

    #[test]
    fn jitter_stays_between_half_and_full_ceiling() {
        for unit in [0.0, 0.25, 0.5, 0.999, 1.0] {
            let mut b = Backoff::new(S, 60 * S);
            for _ in 0..3 {
                b.next_delay_with(1.0);
            }
            // attempt 3 -> ceiling 8s
            let d = b.next_delay_with(unit);
            assert!(d >= 4 * S && d <= 8 * S, "unit {unit} gave {d:?}");
        }
        let mut b = Backoff::new(S, 60 * S);
        assert_eq!(b.next_delay_with(0.0), S / 2);
    }

    #[test]
    fn reset_restarts_the_schedule() {
        let mut b = Backoff::new(S, 60 * S);
        for _ in 0..5 {
            b.next_delay_with(1.0);
        }
        b.reset();
        assert_eq!(b.attempt(), 0);
        assert_eq!(b.next_delay_with(1.0), S);
    }

    #[test]
    fn huge_attempt_counts_do_not_overflow() {
        let mut b = Backoff::new(S, 30 * S);
        for _ in 0..200 {
            let d = b.next_delay_with(1.0);
            assert!(d <= 30 * S);
        }
    }

    #[test]
    fn bad_random_input_is_clamped() {
        let mut b = Backoff::new(S, 30 * S);
        assert!(b.next_delay_with(f64::NAN) <= S);
        assert!(b.next_delay_with(-5.0) >= S);
        assert!(b.next_delay_with(9.0) <= 4 * S); // attempt 2: ceiling 4s
    }
}
