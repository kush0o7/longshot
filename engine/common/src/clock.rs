use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock nanoseconds since the Unix epoch (0 if the clock is before 1970).
pub fn wall_now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Pairs a monotonic clock with the wall-clock reading taken at the same
/// moment. Monotonic nanoseconds only mean something relative to a start
/// point, so every capture file records `wall_at_origin_ns` in its header.
///
/// `mono_ns` never goes backwards (immune to NTP steps). On macOS the
/// underlying clock does not tick while the machine sleeps, so after a laptop
/// sleep `wall_ns - mono_ns` drifts. That is expected, and useful evidence.
#[derive(Debug, Clone, Copy)]
pub struct Clock {
    origin: Instant,
    wall_at_origin_ns: u64,
}

impl Clock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            wall_at_origin_ns: wall_now_ns(),
        }
    }

    pub fn wall_at_origin_ns(&self) -> u64 {
        self.wall_at_origin_ns
    }

    pub fn mono_ns(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// `(mono_ns, wall_ns)` read back to back.
    pub fn stamp(&self) -> (u64, u64) {
        (self.mono_ns(), wall_now_ns())
    }
}

impl Default for Clock {
    fn default() -> Self {
        Self::new()
    }
}
