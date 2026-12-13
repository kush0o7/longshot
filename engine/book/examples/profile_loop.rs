//! A steady workload for profilers: replay the real capture's frames through the
//! production reader + books, over and over, for N seconds.
//!   cargo build --release -p longshot-book --example profile_loop
//!   ./target/release/examples/profile_loop ../data 20
use longshot_book::BookSet;
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::path::Path;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cap = replay::load(Path::new(a.get(1).map_or("../data", String::as_str))).expect("load");
    let secs: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(20);
    let mut counts: std::collections::HashMap<RunId, usize> = Default::default();
    for (r, rec) in &cap.records {
        if rec.kind == Kind::Msg {
            *counts.entry(*r).or_default() += 1;
        }
    }
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("frames");
    let mut assets: Vec<String> = Vec::new();
    let mut frames: Vec<Vec<u8>> = Vec::new();
    for (_, rec) in cap.records.iter().filter(|(r, _)| *r == run) {
        match rec.kind {
            Kind::Ctl => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) {
                    if v.get("event").and_then(|e| e.as_str()) == Some("subscribed") && assets.is_empty() {
                        assets = v["assets"].as_array().unwrap().iter().filter_map(|x| x.as_str().map(String::from)).collect();
                    }
                }
            }
            Kind::Msg => frames.push(rec.payload.to_vec()),
            Kind::Pong => {}
        }
    }
    let mut set = BookSet::new();
    for x in &assets {
        set.intern(x, 100);
    }
    let end = Instant::now() + Duration::from_secs(secs);
    let (mut passes, mut n) = (0u64, 0u64);
    while Instant::now() < end {
        for f in &frames {
            set.apply_frame_fast(f);
        }
        passes += 1;
        n += frames.len() as u64;
    }
    println!("{passes} passes, {n} frames, ready books {}, fallbacks {}", set.ready_count(), set.counters.fast_fallbacks);
}
