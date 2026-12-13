//! Whole-pipeline-of-the-reader benchmark on the real capture: parse + book update, per frame.
//! Contenders (each applies frames to its own BookSet, so book work is included for all):
//!   serde_json   : reference typed decode (allocates)
//!   sonic-rs     : the race winner, typed decode (allocates)
//!   fast general : allocation-free span reader (stencil switched off)
//!   fast+stencil : allocation-free span reader + price_change stencil (production)
//! Passes are interleaved; "mean" is a whole pass divided by frames (no per-frame timer);
//! percentiles use a per-frame timer (41 ns tick).
//!   cargo run --release -p longshot-book --example reader_bench -- ../data

use longshot_book::BookSet;
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

type Apply = fn(&mut BookSet, &[u8]);

fn pct(v: &mut [u32], q: f64) -> u32 {
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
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
    let is_pc: Vec<bool> = frames.iter().map(|f| {
        let pat: &[u8] = b"\"event_type\":\"price_change\"";
        f.windows(pat.len()).any(|w| w == pat)
    }).collect();
    let n_pc = is_pc.iter().filter(|x| **x).count();
    println!("corpus: {} real frames ({} price_change, {} other); M1 Air, release, single thread; 11 interleaved passes, median", frames.len(), n_pc, frames.len() - n_pc);

    let contenders: Vec<(&str, Apply, bool)> = vec![
        ("serde_json (reference, allocates)", |s, f| s.apply_frame(f), true),
        ("sonic-rs typed (allocates)", |s, f| s.apply_frame_sonic(f), true),
        ("allocation-free general reader", |s, f| s.apply_frame_fast(f), false),
        ("allocation-free + price_change stencil", |s, f| s.apply_frame_fast(f), true),
    ];
    let mut sets: Vec<BookSet> = contenders
        .iter()
        .map(|c| {
            let mut s = BookSet::new();
            s.targeted = c.2;
            for a in &assets {
                s.intern(a, 100);
            }
            s
        })
        .collect();
    // [contender][pass] -> (mean ns per frame over price_change frames, over all frames, per-frame ns for pc)
    let mut mean_all = vec![Vec::new(); contenders.len()];
    let mut mean_pc = vec![Vec::new(); contenders.len()];
    let mut per_pc: Vec<Vec<Vec<u32>>> = vec![Vec::new(); contenders.len()];
    for pass in 0..12 {
        for (ci, c) in contenders.iter().enumerate() {
            let set = &mut sets[ci];
            // whole-pass timing, split by class using one timer read per frame is too coarse, so time two sweeps
            let t = Instant::now();
            for f in &frames {
                (c.1)(set, black_box(f));
            }
            let all = t.elapsed().as_nanos() as f64 / frames.len() as f64;
            // price_change-only sweep with per-frame timers (books are warm and live)
            let mut per = Vec::with_capacity(n_pc);
            let t2 = Instant::now();
            for (i, f) in frames.iter().enumerate() {
                if is_pc[i] {
                    let a = Instant::now();
                    (c.1)(set, black_box(f));
                    per.push(a.elapsed().as_nanos() as u32);
                }
            }
            let _ = t2;
            if pass > 0 {
                mean_all[ci].push(all);
                per_pc[ci].push(per);
            }
        }
    }
    for ci in 0..contenders.len() {
        // mean of price_change per-frame timers (timer overhead ~43 ns included; same for everyone)
        let mut means: Vec<f64> = per_pc[ci].iter().map(|v| v.iter().map(|x| f64::from(*x)).sum::<f64>() / v.len() as f64).collect();
        means.sort_by(|a, b| a.partial_cmp(b).unwrap());
        mean_pc[ci] = means;
    }
    println!("\n{:<42} {:>14} {:>26} {:>10} {:>10} {:>10}", "reader", "all-frames mean", "price_change mean (min-max)", "p50", "p99", "p99.9");
    let base_all = med(&mut mean_all[1].clone());
    let base_pc = mean_pc[1][mean_pc[1].len() / 2];
    for (ci, c) in contenders.iter().enumerate() {
        let mut v = per_pc[ci][per_pc[ci].len() / 2].clone();
        let (p50, p99, p999) = (pct(&mut v, 0.5), pct(&mut v, 0.99), pct(&mut v, 0.999));
        let m = &mean_pc[ci];
        let ma = med(&mut mean_all[ci].clone());
        println!("{:<42} {:>11.0} ns {:>12.0} ns ({:.0}-{:.0}) {:>8} ns {:>8} ns {:>8} ns   [vs sonic-rs: all {:.2}x, price_change {:.2}x]", c.0, ma, m[m.len() / 2], m[0], m[m.len() - 1], p50, p99, p999, base_all / ma, base_pc / m[m.len() / 2]);
    }
}

fn med(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}
