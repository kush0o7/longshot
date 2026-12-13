//! Parser race (Level 3 SETUP). Today only the serde_json reference is entered;
//! see `longshot_book::race` for the fairness rules. To enter simd-json or
//! sonic-rs: add the dependency (needs the owner's approval), write a ~15-line
//! `impl FrameParser`, and push it into `contenders` below. The oracle will
//! refuse to time it unless it matches the reference on every real frame.
//!
//!   cargo run --release -p longshot-book --example parser_race -- ../data

use longshot_book::race::{check_against_reference, race, BufferMode, FrameParser, SerdeTyped, SimdJson, SonicRs};
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::path::Path;
use std::process::Command;

fn sysctl(key: &str) -> String {
    Command::new("sysctl").args(["-n", key]).output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()).unwrap_or_else(|| "unknown".into())
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "../data".into());
    let cap = replay::load(Path::new(&path)).expect("load capture");
    let mut counts: std::collections::HashMap<RunId, usize> = Default::default();
    for (r, rec) in &cap.records {
        if rec.kind == Kind::Msg {
            *counts.entry(*r).or_default() += 1;
        }
    }
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("no data frames");
    let frames: Vec<Vec<u8>> = cap.records.iter().filter(|(r, rec)| *r == run && rec.kind == Kind::Msg).map(|(_, rec)| rec.payload.to_vec()).collect();
    let big = frames.iter().filter(|f| f.first() == Some(&b'[')).count();
    let bytes: usize = frames.iter().map(Vec::len).sum();

    println!("==== PARSER RACE ====");
    println!("machine: {} ({}), macOS {}; release build, single thread", sysctl("machdep.cpu.brand_string"), sysctl("hw.model"), sysctl("kern.osproductversion"));
    println!("corpus : {} real frames, {:.1} MB ({} snapshot arrays, {} single-message frames)", frames.len(), bytes as f64 / 1e6, big, frames.len() - big);

    let mut reference = SerdeTyped;
    let mut contenders: Vec<Box<dyn FrameParser>> = vec![Box::new(SerdeTyped)];
    contenders.push(Box::new(SimdJson));
    contenders.push(Box::new(SonicRs));

    for c in contenders.iter_mut() {
        match check_against_reference(&mut reference, c.as_mut(), &frames) {
            Ok(()) => println!("oracle : {:<44} matches the reference on all {} frames", c.name(), frames.len()),
            Err(d) => {
                println!("DISQUALIFIED {}: frame {} - {}", d.contender, d.frame_index, d.why);
                std::process::exit(2);
            }
        }
    }
    // Which frames are which: a frame is a "snapshot" if it is a JSON array or a book object.
    let has = |f: &[u8], pat: &[u8]| f.windows(pat.len()).any(|w| w == pat);
    let is_snap: Vec<bool> = frames.iter().map(|f| f.first() == Some(&b'[') || has(f, b"\"event_type\":\"book\"")).collect();
    let is_pc: Vec<bool> = frames.iter().map(|f| has(f, b"\"event_type\":\"price_change\"")).collect();
    println!("classes: {} snapshot frames, {} price_change frames, {} other", is_snap.iter().filter(|x| **x).count(), is_pc.iter().filter(|x| **x).count(), frames.len() - is_snap.iter().filter(|x| **x).count() - is_pc.iter().filter(|x| **x).count());

    for mode in [BufferMode::Owned, BufferMode::SharedReadOnly] {
        println!("\nbuffer mode: {mode:?}  (9 interleaved passes, median pass reported)");
        let ts = race(&mut contenders, &frames, 9, mode);
        for (label, pick) in [("ALL frames", None), ("price_change", Some(&is_pc)), ("book snapshot", Some(&is_snap))] {
            println!("  -- {label}");
            for t in &ts {
                let f = |i: usize| pick.is_none_or(|p| p[i]);
                println!(
                    "  {:<36} p50 {:>6} ns  p99 {:>7} ns  p99.9 {:>8} ns   {:>7.1} MB/s",
                    t.name,
                    t.pct_where(0.5, f),
                    t.pct_where(0.99, f),
                    t.pct_where(0.999, f),
                    t.mb_per_s_where(&frames, f)
                );
            }
        }
    }
}
