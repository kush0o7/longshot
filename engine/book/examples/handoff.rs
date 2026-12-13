//! Where does the extra ~600 ns of the pipeline go, compared with parsing inline?
//!
//! Plain words: we time the same frames four ways and subtract.
//!   timer     = what one clock read costs (every latency number pays for two)
//!   apply     = parse + book update, measured WITHOUT a stopwatch around each frame
//!   inline    = apply, but with a stopwatch around each frame
//!   hand-off  = frame goes through the ring to the other thread, and the owner does NOTHING
//!   pipeline  = hand-off + the real apply
//!
//!   cargo run --release -p longshot-book --example handoff -- ../data

use longshot_book::pipeline::{channel, Config, Ctl, WaitMode};
use longshot_book::BookSet;
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

fn pct(v: &mut [u32], q: f64) -> u32 {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
}
fn med(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn paced_pipeline(frames: &[Vec<u8>], assets: &[String], gap_ns: u64, real_apply: bool, wait: WaitMode) -> Vec<u32> {
    let origin = Instant::now();
    let (mut feeder, owner) = channel(Config { wait, ring_slots: 1024, notice_slots: 64, latency_capacity: frames.len() + 8 }, origin);
    let h = std::thread::spawn(move || {
        if real_apply {
            owner.run(BookSet::new(), |s, f| s.apply_frame_fast(f))
        } else {
            owner.run(BookSet::new(), |_, f| {
                black_box(f.len());
            })
        }
    });
    feeder.send_ctl(Ctl::Subscribed(assets.to_vec()));
    let start = feeder.now_ns() + 2_000_000;
    for (i, f) in frames.iter().enumerate() {
        let target = start + i as u64 * gap_ns;
        while feeder.now_ns() < target {
            std::hint::spin_loop();
        }
        let t = feeder.now_ns();
        feeder.offer_frame(t, f);
    }
    drop(feeder);
    h.join().expect("owner").latencies_ns
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "../data".into());
    let cap = replay::load(Path::new(&path)).expect("load");
    let mut counts: std::collections::HashMap<RunId, usize> = Default::default();
    for (r, rec) in &cap.records {
        if rec.kind == Kind::Msg {
            *counts.entry(*r).or_default() += 1;
        }
    }
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("frames");
    let mut assets: Vec<String> = Vec::new();
    for (_, rec) in cap.records.iter().filter(|(r, rec)| *r == run && rec.kind == Kind::Ctl) {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) {
            if v.get("event").and_then(|e| e.as_str()) == Some("subscribed") && assets.is_empty() {
                assets = v["assets"].as_array().unwrap().iter().filter_map(|a| a.as_str().map(String::from)).collect();
            }
        }
    }
    // Only ordinary price_change frames: no snapshots, so nothing queues behind a big parse.
    let frames: Vec<Vec<u8>> = cap.records.iter().filter(|(r, rec)| *r == run && rec.kind == Kind::Msg && rec.payload.first() == Some(&b'{') && rec.payload.len() < 3000).map(|(_, rec)| rec.payload.to_vec()).take(8000).collect();
    println!("==== HAND-OFF BREAKDOWN (our code only) ====");
    println!("{} ordinary frames ({} B average), paced 20 us apart so the ring is always empty on arrival; 7 runs each, median of runs shown with min-max", frames.len(), frames.iter().map(Vec::len).sum::<usize>() / frames.len());

    // 1. one clock read
    let mut reads = Vec::new();
    for _ in 0..7 {
        let n = 5_000_000u32;
        let t = Instant::now();
        let mut acc = 0u128;
        for _ in 0..n {
            acc = acc.wrapping_add(black_box(Instant::now()).elapsed().as_nanos());
        }
        black_box(acc);
        reads.push(t.elapsed().as_nanos() as f64 / f64::from(n));
    }
    println!("\n1. one clock read (Instant::now + elapsed pair, amortised): {:.1} ns  (min {:.1}, max {:.1}); tick size ~41 ns", med(&mut reads.clone()), reads.iter().cloned().fold(f64::MAX, f64::min), reads.iter().cloned().fold(0.0, f64::max));

    // 2/3. apply without and with a stopwatch per frame
    let mut batch = Vec::new();
    let mut inline = Vec::new();
    for _ in 0..7 {
        let mut set = BookSet::new();
        for a in &assets {
            set.intern(a, 100);
        }
        for f in &frames {
            set.apply_frame_fast(f); // warm
        }
        let t = Instant::now();
        for f in &frames {
            set.apply_frame_fast(black_box(f));
        }
        batch.push(t.elapsed().as_nanos() as f64 / frames.len() as f64);
        let mut per: Vec<u32> = Vec::with_capacity(frames.len());
        for f in &frames {
            let t = Instant::now();
            set.apply_frame_fast(black_box(f));
            per.push(t.elapsed().as_nanos() as u32);
        }
        inline.push(f64::from(pct(&mut per, 0.5)));
    }
    println!("2. apply (parse + book update), no stopwatch per frame, mean of the whole batch: {:.0} ns/frame (min {:.0}, max {:.0})", med(&mut batch.clone()), batch.iter().cloned().fold(f64::MAX, f64::min), batch.iter().cloned().fold(0.0, f64::max));
    println!("3. inline p50 WITH a stopwatch around each frame: {:.0} ns (min {:.0}, max {:.0})", med(&mut inline.clone()), inline.iter().cloned().fold(f64::MAX, f64::min), inline.iter().cloned().fold(0.0, f64::max));

    // 4/5. through the ring
    for (label, real, wait) in [("4. hand-off only (owner does nothing), spinning owner", false, WaitMode::Spin), ("5. full pipeline (hand-off + real apply), spinning owner", true, WaitMode::Spin)] {
        let (mut p50, mut p99, mut p999) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..7 {
            let mut v = paced_pipeline(&frames, &assets, 20_000, real, wait);
            p50.push(f64::from(pct(&mut v, 0.5)));
            p99.push(f64::from(pct(&mut v, 0.99)));
            p999.push(f64::from(pct(&mut v, 0.999)));
        }
        let mm = |v: &Vec<f64>| (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0.0, f64::max));
        println!("{label}:\n     p50 {:.0} ns ({:.0}-{:.0})   p99 {:.0} ns ({:.0}-{:.0})   p99.9 {:.0} ns ({:.0}-{:.0})", med(&mut p50.clone()), mm(&p50).0, mm(&p50).1, med(&mut p99.clone()), mm(&p99).0, mm(&p99).1, med(&mut p999.clone()), mm(&p999).0, mm(&p999).1);
    }

    // 6/7. realistic spacing: the capture averages ~5 ms between frames, so the owner is idle (and its
    //      caches go cold) between frames. Does idle time, not the ring, explain the higher real-time p50?
    let few: Vec<Vec<u8>> = frames.iter().take(600).cloned().collect();
    for (label, wait) in [("6. full pipeline at 5 ms spacing, spinning owner", WaitMode::Spin), ("7. full pipeline at 5 ms spacing, owner sleeps after 50 us of idle", WaitMode::Hybrid { spin_ns: 50_000 })] {
        let (mut p50, mut p99) = (Vec::new(), Vec::new());
        for _ in 0..5 {
            let mut v = paced_pipeline(&few, &assets, 5_000_000, true, wait);
            p50.push(f64::from(pct(&mut v, 0.5)));
            p99.push(f64::from(pct(&mut v, 0.99)));
        }
        let mm = |v: &Vec<f64>| (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0.0, f64::max));
        println!("{label}:\n     p50 {:.0} ns ({:.0}-{:.0})   p99 {:.0} ns ({:.0}-{:.0})", med(&mut p50.clone()), mm(&p50).0, mm(&p50).1, med(&mut p99.clone()), mm(&p99).0, mm(&p99).1);
    }
}
