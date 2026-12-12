use longshot_common::stats::{self, Stats};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::time::{interval_at, MissedTickBehavior};

/// Print one status line every `every` until shutdown.
pub async fn run(stats: Arc<Stats>, every: Duration, started: Instant, mut shutdown: watch::Receiver<bool>) {
    let mut tick = interval_at(tokio::time::Instant::now() + every, every);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut prev = stats.snapshot();
    let mut prev_at = Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let cur = stats.snapshot();
                let now = Instant::now();
                println!("{}", stats::interval_line(&prev, &cur, now - prev_at, started.elapsed()));
                prev = cur;
                prev_at = now;
            }
            _ = shutdown.changed() => return,
        }
    }
}
