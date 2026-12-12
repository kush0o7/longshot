//! Parser race (Level 3 SETUP). Today only the serde_json reference is entered;
//! see `longshot_book::race` for the fairness rules. To enter simd-json or
//! sonic-rs: add the dependency (needs the owner's approval), write a ~15-line
//! `impl FrameParser`, and push it into `contenders` below. The oracle will
//! refuse to time it unless it matches the reference on every real frame.
//!
//!   cargo run --release -p longshot-book --example parser_race -- ../data

use longshot_book::race::{check_against_reference, race, BufferMode, FrameParser, SerdeTyped};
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

    println!("==== PARSER RACE (setup; only the reference is entered) ====");
    println!("machine: {} ({}), macOS {}; release build, single thread", sysctl("machdep.cpu.brand_string"), sysctl("hw.model"), sysctl("kern.osproductversion"));
    println!("corpus : {} real frames, {:.1} MB ({} snapshot arrays, {} single-message frames)", frames.len(), bytes as f64 / 1e6, big, frames.len() - big);

    let mut reference = SerdeTyped;
    let mut contenders: Vec<Box<dyn FrameParser>> = vec![Box::new(SerdeTyped)];
    // contenders.push(Box::new(SimdJson));   // after approval
    // contenders.push(Box::new(SonicRs));    // after approval

    for c in contenders.iter_mut() {
        match check_against_reference(&mut reference, c.as_mut(), &frames) {
            Ok(()) => println!("oracle : {:<44} matches the reference on all {} frames", c.name(), frames.len()),
            Err(d) => {
                println!("DISQUALIFIED {}: frame {} - {}", d.contender, d.frame_index, d.why);
                std::process::exit(2);
            }
        }
    }
    for mode in [BufferMode::Owned, BufferMode::SharedReadOnly] {
        println!("\nbuffer mode: {mode:?}  (5 interleaved passes, median pass reported)");
        for t in race(&mut contenders, &frames, 5, mode) {
            println!(
                "  {:<44} {:>7.1} ns/frame avg   p50 {:>6} ns  p99 {:>7} ns  p99.9 {:>8} ns   {:>7.1} MB/s",
                t.name,
                t.ns_per_frame(),
                t.pct(0.5),
                t.pct(0.99),
                t.pct(0.999),
                t.mb_per_s()
            );
        }
    }
}
