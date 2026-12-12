use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Live counters shared by the network task, writer and reporter.
#[derive(Debug, Default)]
pub struct Stats {
    /// Data frames received (excludes heartbeat PONGs).
    pub msgs: AtomicU64,
    /// Payload bytes of those data frames.
    pub bytes: AtomicU64,
    pub pongs: AtomicU64,
    /// Reconnect attempts scheduled after a connection ended.
    pub reconnects: AtomicU64,
    /// Records dropped because the writer channel was full (or closed).
    pub dropped: AtomicU64,
    /// Records the writer has put on disk.
    pub written: AtomicU64,
    /// Records the writer failed to write (I/O errors).
    pub write_errors: AtomicU64,
    /// Gauge: records currently sitting in the channel.
    pub queued: AtomicU64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub msgs: u64,
    pub bytes: u64,
    pub pongs: u64,
    pub reconnects: u64,
    pub dropped: u64,
    pub written: u64,
    pub write_errors: u64,
    pub queued: u64,
}

impl Stats {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            msgs: self.msgs.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            pongs: self.pongs.load(Relaxed),
            reconnects: self.reconnects.load(Relaxed),
            dropped: self.dropped.load(Relaxed),
            written: self.written.load(Relaxed),
            write_errors: self.write_errors.load(Relaxed),
            queued: self.queued.load(Relaxed),
        }
    }
}

fn per_sec(delta: u64, dt: Duration) -> f64 {
    let s = dt.as_secs_f64();
    if s > 0.0 { delta as f64 / s } else { 0.0 }
}

/// One periodic status line: totals plus rates over the last interval.
pub fn interval_line(prev: &Snapshot, cur: &Snapshot, dt: Duration, elapsed: Duration) -> String {
    format!(
        "[{:>6}s] msgs={} msg/s={:.1} bytes/s={:.0} reconnects={} queue={} dropped={} write_errors={}",
        elapsed.as_secs(),
        cur.msgs,
        per_sec(cur.msgs.saturating_sub(prev.msgs), dt),
        per_sec(cur.bytes.saturating_sub(prev.bytes), dt),
        cur.reconnects,
        cur.queued,
        cur.dropped,
        cur.write_errors,
    )
}

/// End-of-run summary with whole-run averages.
pub fn summary(s: &Snapshot, elapsed: Duration, files: usize) -> String {
    format!(
        "---- run summary ----\n\
         duration:      {:.1}s\n\
         messages:      {} ({:.1}/s)\n\
         bytes:         {} ({:.0}/s)\n\
         pongs:         {}\n\
         reconnects:    {}\n\
         dropped:       {}\n\
         written:       {}\n\
         write_errors:  {}\n\
         files:         {}\n\
         queue at exit: {}",
        elapsed.as_secs_f64(),
        s.msgs,
        per_sec(s.msgs, elapsed),
        s.bytes,
        per_sec(s.bytes, elapsed),
        s.pongs,
        s.reconnects,
        s.dropped,
        s.written,
        s.write_errors,
        files,
        s.queued,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_use_the_interval_delta() {
        let prev = Snapshot { msgs: 100, bytes: 1_000, ..Default::default() };
        let cur = Snapshot { msgs: 150, bytes: 6_000, dropped: 3, ..Default::default() };
        let line = interval_line(&prev, &cur, Duration::from_secs(10), Duration::from_secs(60));
        assert!(line.contains("msg/s=5.0"), "{line}");
        assert!(line.contains("bytes/s=500"), "{line}");
        assert!(line.contains("dropped=3"), "{line}");
    }

    #[test]
    fn zero_interval_does_not_divide_by_zero() {
        let s = Snapshot::default();
        let line = interval_line(&s, &s, Duration::ZERO, Duration::ZERO);
        assert!(line.contains("msg/s=0.0"));
    }
}
