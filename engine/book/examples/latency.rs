//! Level 3: how long does OUR code take, from "frame received" to "book updated"?
//!
//! Network time is NOT in these numbers (see the `network` example).
//!
//!   cargo run --release -p longshot-book --example latency -- ../data [runs] [speed]
//!
//! Two replay modes, both fed from the real capture:
//!  INLINE    one thread: stamp, parse + apply, stamp. No queue. Deterministic:
//!            same bytes, same order, every run. This is "code speed".
//!  PIPELINE  paced replay of the capture's own arrival times (x `speed`) through
//!            the real ring into the book-owner thread: stamp at "receive",
//!            stamp when the book is updated. Includes ring wait + thread hand-off.
//!
//! The clock only ticks every ~41 ns on this machine, so single numbers are
//! quantised; inline mode also reports batch means (256 frames per timer read).

use longshot_book::pipeline::{channel, Config, Ctl, WaitMode};
use longshot_book::BookSet;
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn sysctl(key: &str) -> String {
    Command::new("sysctl").args(["-n", key]).output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()).unwrap_or_else(|| "unknown".into())
}

#[cfg(target_os = "macos")]
extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
}

/// macOS: ask the scheduler to treat this thread as user-interactive (performance cores, high priority).
fn set_interactive_qos() {
    #[cfg(target_os = "macos")]
    // SAFETY: plain libSystem call that only changes the calling thread's scheduling class.
    unsafe {
        pthread_set_qos_class_self_np(0x21, 0);
    }
}

enum Ev {
    Pong { mono_ns: u64 },
    Frame { mono_ns: u64, bytes: Vec<u8> },
    Subscribed(Vec<String>),
    Down,
}

fn pct(v: &mut [u32], q: f64) -> u32 {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
}

fn spin_until(origin: Instant, target_ns: u64) {
    while (origin.elapsed().as_nanos() as u64) < target_ns {
        std::hint::spin_loop();
    }
}

struct RunStats {
    p50: u32,
    p99: u32,
    p999: u32,
    max: u32,
    n: usize,
    dropped: u64,
}

fn inline_run(events: &[Ev]) -> (RunStats, RunStats) {
    let mut set = BookSet::new();
    let mut per: Vec<u32> = Vec::with_capacity(events.len());
    let mut batch_means: Vec<u32> = Vec::new();
    let (mut batch_start, mut in_batch) = (Instant::now(), 0u32);
    for ev in events {
        match ev {
            Ev::Subscribed(a) => {
                set.mark_all_not_ready();
                for x in a {
                    set.intern(x, 100);
                }
            }
            Ev::Down => set.mark_all_not_ready(),
            Ev::Pong { .. } => {}
            Ev::Frame { bytes, .. } => {
                let t = Instant::now();
                set.apply_frame_fast(bytes);
                per.push(t.elapsed().as_nanos() as u32);
            }
        }
    }
    // Second pass over the same frames purely to get batch means (timer read once per 256 frames).
    let mut set2 = BookSet::new();
    for ev in events {
        match ev {
            Ev::Subscribed(a) => {
                set2.mark_all_not_ready();
                for x in a {
                    set2.intern(x, 100);
                }
            }
            Ev::Down => set2.mark_all_not_ready(),
            Ev::Pong { .. } => {}
            Ev::Frame { bytes, .. } => {
                if in_batch == 0 {
                    batch_start = Instant::now();
                }
                set2.apply_frame_fast(bytes);
                in_batch += 1;
                if in_batch == 256 {
                    batch_means.push((batch_start.elapsed().as_nanos() / 256) as u32);
                    in_batch = 0;
                }
            }
        }
    }
    let mk = |mut v: Vec<u32>| RunStats { p50: pct(&mut v, 0.5), p99: pct(&mut v, 0.99), p999: pct(&mut v, 0.999), max: *v.last().unwrap_or(&0), n: v.len(), dropped: 0 };
    (mk(per), mk(batch_means))
}

struct Knobs {
    qos_owner: bool,
    qos_feeder: bool,
    wait: WaitMode,
    sleepy_feeder: bool,
}

fn pipeline_run(events: &[Ev], speed: f64, k: &Knobs) -> (RunStats, Vec<u32>) {
    let origin = Instant::now();
    let (mut feeder, owner) = channel(Config { wait: k.wait, ring_slots: 8192, notice_slots: 256, latency_capacity: events.len() + 16 }, origin);
    let qos_owner = k.qos_owner;
    let h = std::thread::spawn(move || {
        if qos_owner {
            set_interactive_qos();
        }
        owner.run(BookSet::new(), |s, f| s.apply_frame_fast(f))
    });
    if k.qos_feeder {
        set_interactive_qos();
    }
    let first = events.iter().find_map(|e| if let Ev::Frame { mono_ns, .. } = e { Some(*mono_ns) } else { None }).unwrap_or(0);
    let start = origin.elapsed().as_nanos() as u64 + 1_000_000;
    for ev in events {
        match ev {
            Ev::Subscribed(a) => {
                feeder.send_ctl(Ctl::Subscribed(a.clone()));
            }
            Ev::Down => {
                feeder.send_ctl(Ctl::Down);
            }
            Ev::Pong { .. } => {}
            Ev::Frame { mono_ns, bytes } => {
                let target = start + ((mono_ns - first) as f64 / speed) as u64;
                if k.sleepy_feeder {
                    // Sleep most of the gap (cheap on CPU), then spin the last 300 us for accuracy.
                    let now = origin.elapsed().as_nanos() as u64;
                    if target > now + 400_000 {
                        std::thread::sleep(std::time::Duration::from_nanos(target - now - 300_000));
                    }
                }
                spin_until(origin, target);
                let t = feeder.now_ns();
                feeder.offer_frame(t, bytes);
            }
        }
    }
    let dropped = feeder.stats.dropped;
    drop(feeder);
    let mut rep = h.join().expect("owner thread");
    let lat = std::mem::take(&mut rep.latencies_ns);
    let mut v = lat.clone();
    (RunStats { p50: pct(&mut v, 0.5), p99: pct(&mut v, 0.99), p999: pct(&mut v, 0.999), max: *v.last().unwrap_or(&0), n: v.len(), dropped }, lat)
}

/// Do the slow frames (> 5 ms) line up with big snapshots, PONG/heartbeat moments, or neither?
fn explain_outliers(events: &[Ev], lat: &[u32]) {
    let mut frame_ts: Vec<u64> = Vec::new();
    let mut is_array: Vec<bool> = Vec::new();
    let mut pongs: Vec<u64> = Vec::new();
    for e in events {
        match e {
            Ev::Frame { mono_ns, bytes } => {
                frame_ts.push(*mono_ns);
                is_array.push(bytes.first() == Some(&b'['));
            }
            Ev::Pong { mono_ns } => pongs.push(*mono_ns),
            _ => {}
        }
    }
    let t0 = frame_ts.first().copied().unwrap_or(0);
    let (mut after_snap, mut near_pong, mut neither) = (0, 0, 0);
    let mut worst: Vec<(u32, f64)> = Vec::new();
    for (i, &l) in lat.iter().enumerate() {
        if l < 5_000_000 || i >= frame_ts.len() {
            continue;
        }
        let ts = frame_ts[i];
        let snap = (0..=i).rev().take(3000).any(|j| is_array[j] && ts.saturating_sub(frame_ts[j]) < 100_000_000);
        let pong = pongs.iter().any(|p| p.abs_diff(ts) < 50_000_000);
        if snap {
            after_snap += 1;
        } else if pong {
            near_pong += 1;
        } else {
            neither += 1;
        }
        worst.push((l, (ts - t0) as f64 / 1e9));
    }
    worst.sort_by_key(|w| std::cmp::Reverse(w.0));
    let total = after_snap + near_pong + neither;
    println!("      frames slower than 5 ms: {total}  (within 100 ms after a big snapshot: {after_snap}; within 50 ms of a PONG: {near_pong}; neither: {neither})");
    if total > 0 {
        let w: Vec<String> = worst.iter().take(4).map(|(l, t)| format!("{:.1} ms at t={:.1}s", f64::from(*l) / 1e6, t)).collect();
        println!("      worst: {}", w.join("; "));
    }
}

fn row(label: &str, i: usize, s: &RunStats) {
    println!("  {label} run {i}: p50 {:>6} ns  p99 {:>7} ns  p99.9 {:>8} ns  max {:>9} ns  (n={}, dropped {})", s.p50, s.p99, s.p999, s.max, s.n, s.dropped);
}

fn spread(label: &str, rs: &[RunStats], f: impl Fn(&RunStats) -> u32) {
    let (mn, mx) = (rs.iter().map(&f).min().unwrap_or(0), rs.iter().map(&f).max().unwrap_or(0));
    println!("    {label:<7} across {} runs: min {mn} ns, max {mx} ns, spread {} ns", rs.len(), mx - mn);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).cloned().unwrap_or_else(|| "../data".into());
    let runs: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
    let speed: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(1.0);
    let cap = replay::load(Path::new(&path)).expect("load capture");
    let mut counts: std::collections::HashMap<RunId, usize> = Default::default();
    for (r, rec) in &cap.records {
        if rec.kind == Kind::Msg {
            *counts.entry(*r).or_default() += 1;
        }
    }
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("no data frames");
    let mut events: Vec<Ev> = Vec::new();
    for (r, rec) in cap.records.iter().filter(|(r, _)| *r == run) {
        let _ = r;
        match rec.kind {
            Kind::Msg => events.push(Ev::Frame { mono_ns: rec.mono_ns, bytes: rec.payload.to_vec() }),
            Kind::Ctl => {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) else { continue };
                match v.get("event").and_then(|e| e.as_str()) {
                    Some("subscribed") => events.push(Ev::Subscribed(v.get("assets").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect())),
                    Some("disconnect" | "connect_failed") => events.push(Ev::Down),
                    _ => {}
                }
            }
            Kind::Pong => events.push(Ev::Pong { mono_ns: rec.mono_ns }),
        }
    }
    let frames = events.iter().filter(|e| matches!(e, Ev::Frame { .. })).count();
    let (lo, hi) = events.iter().filter_map(|e| if let Ev::Frame { mono_ns, .. } = e { Some(*mono_ns) } else { None }).fold((u64::MAX, 0), |(a, b), x| (a.min(x), b.max(x)));
    println!("==== LATENCY: our code only (no network time in these numbers) ====");
    println!("machine: {} ({}), macOS {}; release build; NO core pinning; fanless laptop, so heat can slow later runs", sysctl("machdep.cpu.brand_string"), sysctl("hw.model"), sysctl("kern.osproductversion"));
    println!("timer: std Instant, ~41 ns tick on this machine; each stamp pair itself costs ~tens of ns");
    println!("corpus: {frames} real frames spanning {:.1} s of capture time", (hi - lo) as f64 / 1e9);

    let only_pipeline = std::env::var("LAT_ONLY_PIPELINE").is_ok();
    if !only_pipeline {
        println!("\nINLINE replay (one thread, no queue; parse + book update per frame; {runs} runs)");
        let mut per = Vec::new();
        let mut batch = Vec::new();
        for i in 1..=runs {
            let (p, b) = inline_run(&events);
            row("per-frame", i, &p);
            row("256-batch mean", i, &b);
            per.push(p);
            batch.push(b);
        }
        spread("p50", &per, |s| s.p50);
        spread("p99", &per, |s| s.p99);
        spread("p99.9", &per, |s| s.p999);
    }

    let qos = std::env::var("LAT_QOS").unwrap_or_else(|_| "none".into());
    let wait = match std::env::var("LAT_WAIT").as_deref() {
        Ok("hybrid") => WaitMode::Hybrid { spin_ns: 50_000 },
        _ => WaitMode::Spin,
    };
    let knobs = Knobs { qos_owner: qos == "owner" || qos == "both", qos_feeder: qos == "both", wait, sleepy_feeder: std::env::var("LAT_SLEEPY_FEEDER").is_ok() };
    println!("\nPIPELINE replay (paced at the capture's own timing x{speed}; ring + owner thread; {runs} runs; qos={qos}; owner wait={:?})", knobs.wait);
    let mut pl = Vec::new();
    for i in 1..=runs {
        let (s, lat) = pipeline_run(&events, speed, &knobs);
        row("receive->updated", i, &s);
        explain_outliers(&events, &lat);
        pl.push(s);
    }
    spread("p50", &pl, |s| s.p50);
    spread("p99", &pl, |s| s.p99);
    spread("p99.9", &pl, |s| s.p999);
}
