//! Network delay, reported SEPARATELY from code speed. Nothing here is ever
//! added to the latency numbers of our own code.
//!
//! Two views, with very different trust levels:
//!  1. PING -> PONG round trip. Both ends of the stopwatch are our own
//!     monotonic clock, so this is a real measurement of "our send -> their
//!     reply back in our hands" (it includes the venue's tiny reply time and
//!     our own scheduling). Needs `ping_sent` records (new captures only).
//!  2. Venue timestamp vs our wall clock. A ROUGH HINT ONLY: it mixes network
//!     delay, the venue's own stamping delay and the unknown offset between
//!     their clock and ours. A negative number is proof of clock offset.

use longshot_common::record::Kind;
use longshot_common::replay::{Capture, RunId};
use std::collections::HashMap;
use std::fmt::Write as _;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Rtts {
    /// Round trips, nanoseconds, in capture order.
    pub samples_ns: Vec<u64>,
    /// A PING with no PONG before the next PING or the end of that connection.
    pub unanswered: usize,
    /// PINGs seen at all (0 = old capture, no `ping_sent` records).
    pub pings: usize,
    /// Gaps between consecutive PONGs on one connection (always available).
    pub pong_gaps_ns: Vec<u64>,
}

/// Pair every `ping_sent` with the first PONG on the same connection that follows it.
pub fn rtts(cap: &Capture, run: RunId) -> Rtts {
    let mut out = Rtts::default();
    // per connection: the PING waiting for its PONG, and the last PONG time
    let mut waiting: HashMap<u32, u64> = HashMap::new();
    let mut last_pong: HashMap<u32, u64> = HashMap::new();
    for (r, rec) in cap.records.iter().filter(|(r, _)| *r == run) {
        let _ = r;
        match rec.kind {
            Kind::Ctl => {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) else { continue };
                match v.get("event").and_then(|e| e.as_str()) {
                    Some("ping_sent") => {
                        out.pings += 1;
                        if waiting.contains_key(&rec.conn_id) {
                            out.unanswered += 1;
                        }
                        let sent = v.get("sent_mono_ns").and_then(|x| x.as_u64()).unwrap_or(rec.mono_ns);
                        waiting.insert(rec.conn_id, sent);
                    }
                    Some("disconnect" | "connect_failed") => {
                        if waiting.remove(&rec.conn_id).is_some() {
                            out.unanswered += 1;
                        }
                        last_pong.remove(&rec.conn_id);
                    }
                    _ => {}
                }
            }
            Kind::Pong => {
                if let Some(prev) = last_pong.insert(rec.conn_id, rec.mono_ns) {
                    out.pong_gaps_ns.push(rec.mono_ns.saturating_sub(prev));
                }
                if let Some(sent) = waiting.remove(&rec.conn_id) {
                    out.samples_ns.push(rec.mono_ns.saturating_sub(sent));
                }
            }
            Kind::Msg => {}
        }
    }
    out.unanswered += waiting.len();
    out
}

/// `our wall clock - venue timestamp`, milliseconds, for every frame that carries a numeric `timestamp`.
pub fn venue_clock_hint_ms(cap: &Capture, run: RunId) -> Vec<i64> {
    #[derive(serde::Deserialize)]
    struct T<'a> {
        #[serde(borrow, default)]
        timestamp: Option<&'a str>,
    }
    let mut v = Vec::new();
    for (_, rec) in cap.records.iter().filter(|(r, rec)| *r == run && rec.kind == Kind::Msg && !rec.binary) {
        if rec.payload.first() != Some(&b'{') {
            continue;
        }
        let Ok(t) = serde_json::from_slice::<T<'_>>(&rec.payload) else { continue };
        let Some(ms) = t.timestamp.and_then(|s| s.parse::<i64>().ok()) else { continue };
        v.push((rec.wall_ns / 1_000_000) as i64 - ms);
    }
    v
}

fn pct_u64(v: &mut [u64], q: f64) -> u64 {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
}
fn pct_i64(v: &mut [i64], q: f64) -> i64 {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
}

pub fn render(cap: &Capture) -> String {
    let mut runs: Vec<RunId> = Vec::new();
    for (r, _) in &cap.records {
        if !runs.contains(r) {
            runs.push(*r);
        }
    }
    let mut s = String::new();
    let _ = writeln!(s, "==== NETWORK DELAY (kept apart from code speed; never add these to our latency numbers) ====");
    for run in runs {
        let r = rtts(cap, run);
        let _ = writeln!(s, "\nrun pid {} :", run.pid);
        if r.pings > 0 {
            if r.samples_ns.is_empty() {
                let _ = writeln!(s, "  PING->PONG: {} pings, no replies matched ({} unanswered)", r.pings, r.unanswered);
            } else {
                let mut v = r.samples_ns.clone();
                let (mn, mx) = (v.iter().min().copied().unwrap_or(0), v.iter().max().copied().unwrap_or(0));
                let _ = writeln!(
                    s,
                    "  PING->PONG round trip (our clock both ends, REAL measurement): n={} p50 {:.1} ms  p99 {:.1} ms  min {:.1} ms  max {:.1} ms  ({} unanswered)",
                    v.len(),
                    pct_u64(&mut v, 0.5) as f64 / 1e6,
                    pct_u64(&mut v, 0.99) as f64 / 1e6,
                    mn as f64 / 1e6,
                    mx as f64 / 1e6,
                    r.unanswered
                );
                if r.samples_ns.len() < 100 {
                    let _ = writeln!(s, "  (only {} samples: percentiles beyond p50 are rough; a PING goes out every 10 s)", r.samples_ns.len());
                }
            }
        } else if r.pong_gaps_ns.is_empty() {
            let _ = writeln!(s, "  PING->PONG: no heartbeat records in this run");
        } else {
            let mut g = r.pong_gaps_ns.clone();
            let _ = writeln!(
                s,
                "  PING->PONG: this capture predates `ping_sent` records, so the round trip CANNOT be measured. All we have is the gap between consecutive PONGs (nominally 10 s): p50 {:.3} s, min {:.3} s, max {:.3} s. That shows heartbeat regularity, NOT round-trip time.",
                pct_u64(&mut g, 0.5) as f64 / 1e9,
                g.iter().min().copied().unwrap_or(0) as f64 / 1e9,
                g.iter().max().copied().unwrap_or(0) as f64 / 1e9
            );
        }
        let mut h = venue_clock_hint_ms(cap, run);
        if h.is_empty() {
            let _ = writeln!(s, "  venue timestamp hint: no timestamped frames");
        } else {
            let neg = h.iter().filter(|x| **x < 0).count();
            let _ = writeln!(
                s,
                "  venue-timestamp hint (ROUGH; includes unknown clock offset + venue stamping delay): n={} p5 {} ms  p50 {} ms  p95 {} ms; {} of {} are negative, which can only be clock offset",
                h.len(),
                pct_i64(&mut h, 0.05),
                pct_i64(&mut h, 0.5),
                pct_i64(&mut h, 0.95),
                neg,
                h.len()
            );
        }
    }
    s
}
