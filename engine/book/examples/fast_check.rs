//! Whole-capture oracle for the allocation-free reader: reference path and fast
//! path see every real frame; counters must match after EVERY frame and the full
//! books at every checkpoint and at the end. Any difference = disqualified.
//!
//!   cargo run --release -p longshot-book --example fast_check -- ../data

use longshot_book::{BookSet, Side};
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::path::Path;

fn books(set: &BookSet) -> String {
    let mut s = String::new();
    for i in 0..set.len() as u32 {
        let b = set.book(i);
        s += &format!("[{i} r={} t={} {:?}", b.is_ready(), b.tick(), b.counters);
        for side in [Side::Bid, Side::Ask] {
            for l in b.levels(side) {
                s += &format!(" {:?}{}@{}", side, l.price, l.size);
            }
        }
        s.push(']');
    }
    s
}
fn quick(set: &BookSet) -> String {
    let mut c = set.counters;
    c.fast_fallbacks = 0;
    c.targeted_hits = 0;
    c.targeted_declined = 0;
    format!("{c:?} {:?} ready={}", set.totals(), set.ready_count())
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
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("no frames");
    let (mut a, mut b) = (BookSet::new(), BookSet::new());
    let (mut frames, mut checkpoints) = (0u64, 0u64);
    for (_, rec) in cap.records.iter().filter(|(r, _)| *r == run) {
        match rec.kind {
            Kind::Ctl => {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) else { continue };
                match v.get("event").and_then(|e| e.as_str()) {
                    Some("subscribed") => {
                        for set in [&mut a, &mut b] {
                            set.mark_all_not_ready();
                            for x in v.get("assets").and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
                                set.intern(x, 100);
                            }
                        }
                    }
                    Some("disconnect" | "connect_failed") => {
                        a.mark_all_not_ready();
                        b.mark_all_not_ready();
                    }
                    _ => {}
                }
            }
            Kind::Msg => {
                a.apply_frame(&rec.payload);
                b.apply_frame_fast(&rec.payload);
                frames += 1;
                if quick(&a) != quick(&b) || (frames % 500 == 0 && books(&a) != books(&b)) {
                    println!("DISQUALIFIED at frame {frames} (seq {}):\n  ref : {}\n  fast: {}", rec.seq, quick(&a), quick(&b));
                    std::process::exit(2);
                }
                if frames % 500 == 0 {
                    checkpoints += 1;
                }
            }
            Kind::Pong => {}
        }
    }
    if books(&a) != books(&b) {
        println!("DISQUALIFIED: final books differ");
        std::process::exit(2);
    }
    println!("OK: {frames} real frames, counters equal after every frame, full books equal at {checkpoints} checkpoints and at the end");
    println!("    price_change stencil: {} hits, {} declined; general-reader fallbacks to sonic-rs: {} of {frames} frames; parse_errors {}, bad_values {}, unknown_asset {}", b.counters.targeted_hits, b.counters.targeted_declined, b.counters.fast_fallbacks, b.counters.parse_errors, b.counters.bad_values, b.counters.unknown_asset);
}
