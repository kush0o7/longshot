//! BOOK ONLY, NOT END-TO-END.
//!
//! Times how long the order book takes to apply updates that have ALREADY been
//! parsed. Excluded on purpose: network, JSON parsing, string->number
//! conversion, asset-id lookup, disk. Those are Level 3's job and are measured
//! separately; adding them here would blur what is being measured.
//!
//!   cargo run --release -p longshot-book --example bench_book -- ../data
//!
//! Method: replay a real capture once to turn every frame into a numeric event
//! (untimed). Then replay the events through fresh books: one warm-up pass
//! (untimed), then timed passes whose samples are pooled.

use longshot_book::decode::{decode, Msg};
use longshot_book::fixed::{parse_price, parse_size, parse_tick};
use longshot_book::{BookSet, Side};
use longshot_common::record::Kind;
use longshot_common::replay::{self, RunId};
use std::hint::black_box;
use std::ops::Range;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

enum Ev {
    Change { id: u32, side: Side, price: u32, size: u64 },
    Snap { id: u32, tick: Option<u32>, levels: Range<usize> },
    TickChange { id: u32, tick: Option<u32> },
    NotReadyAll,
}

struct Prepared {
    assets: Vec<String>,
    events: Vec<Ev>,
    levels: Vec<(Side, u32, u64)>,
    frames: Vec<Vec<u8>>, // raw payloads, for the context-only measurement
}

fn prepare(cap: &replay::Capture) -> Prepared {
    // Use the largest run (the real session, not a stub).
    let mut counts: std::collections::HashMap<RunId, usize> = Default::default();
    for (r, rec) in &cap.records {
        if rec.kind == Kind::Msg {
            *counts.entry(*r).or_default() += 1;
        }
    }
    let run = counts.iter().max_by_key(|(_, n)| **n).map(|(r, _)| *r).expect("capture has no data frames");
    let mut set = BookSet::new();
    let mut p = Prepared { assets: vec![], events: vec![], levels: vec![], frames: vec![] };
    for (r, rec) in &cap.records {
        if *r != run {
            continue;
        }
        match rec.kind {
            Kind::Ctl => {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) else { continue };
                match v.get("event").and_then(|e| e.as_str()) {
                    Some("subscribed") => {
                        p.events.push(Ev::NotReadyAll);
                        for a in v["assets"].as_array().into_iter().flatten().filter_map(|a| a.as_str()) {
                            if set.id_of(a).is_none() {
                                set.intern(a, 100);
                                p.assets.push(a.to_string());
                            }
                        }
                    }
                    Some("disconnect" | "connect_failed") => p.events.push(Ev::NotReadyAll),
                    _ => {}
                }
            }
            Kind::Msg => {
                let Ok(msgs) = decode(&rec.payload) else { continue };
                p.frames.push(rec.payload.to_vec());
                for m in &msgs {
                    match m {
                        Msg::Book { asset, tick, bids, asks } => {
                            let Some(id) = set.id_of(asset) else { continue };
                            let start = p.levels.len();
                            for (side, ls) in [(Side::Bid, bids), (Side::Ask, asks)] {
                                for l in ls {
                                    if let (Some(pr), Some(sz)) = (parse_price(l.price), parse_size(l.size)) {
                                        p.levels.push((side, pr, sz));
                                    }
                                }
                            }
                            p.events.push(Ev::Snap { id, tick: tick.and_then(parse_tick), levels: start..p.levels.len() });
                        }
                        Msg::PriceChange { changes } => {
                            for c in changes {
                                let Some(id) = set.id_of(c.asset_id) else { continue };
                                let side = if c.side == "BUY" { Side::Bid } else { Side::Ask };
                                if let (Some(pr), Some(sz)) = (parse_price(c.price), parse_size(c.size)) {
                                    p.events.push(Ev::Change { id, side, price: pr, size: sz });
                                }
                            }
                        }
                        Msg::TickSizeChange { asset, new_tick } => {
                            if let Some(id) = set.id_of(asset) {
                                p.events.push(Ev::TickChange { id, tick: parse_tick(new_tick) });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Kind::Pong => {}
        }
    }
    p
}

fn fresh(p: &Prepared) -> BookSet {
    let mut s = BookSet::new();
    for a in &p.assets {
        s.intern(a, 100);
    }
    s
}

#[inline(always)]
fn apply(set: &mut BookSet, p: &Prepared, e: &Ev) {
    match e {
        Ev::Change { id, side, price, size } => {
            black_box(set.apply_change(*id, *side, *price, *size));
        }
        Ev::Snap { id, tick, levels } => {
            let b = set.book_mut(*id);
            b.begin_snapshot(*tick);
            let mut ok = true;
            for &(s, pr, sz) in &p.levels[levels.clone()] {
                ok &= b.snapshot_level(s, pr, sz) == longshot_book::Outcome::Applied;
            }
            b.finish_snapshot(ok);
        }
        Ev::TickChange { id, tick } => set.book_mut(*id).tick_size_change(*tick),
        Ev::NotReadyAll => set.mark_all_not_ready(),
    }
}

fn pct(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let i = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[i]
}

fn sysctl(key: &str) -> String {
    Command::new("sysctl").args(["-n", key]).output().ok().and_then(|o| String::from_utf8(o.stdout).ok()).map(|s| s.trim().to_string()).unwrap_or_else(|| "unknown".into())
}

fn line(label: &str, mut v: Vec<f64>, unit: &str) {
    v.sort_by(|a, b| a.total_cmp(b));
    println!(
        "  {label:<44} n={:<8} p50 {:>9.1} {unit}   p99 {:>9.1} {unit}   p99.9 {:>9.1} {unit}   max {:>10.1} {unit}",
        v.len(),
        pct(&v, 0.5),
        pct(&v, 0.99),
        pct(&v, 0.999),
        v.last().copied().unwrap_or(f64::NAN)
    );
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| "../data".into());
    let cap = replay::load(Path::new(&path)).expect("load capture");
    let prep = prepare(&cap);
    let n_change = prep.events.iter().filter(|e| matches!(e, Ev::Change { .. })).count();
    let n_snap = prep.events.iter().filter(|e| matches!(e, Ev::Snap { .. })).count();

    println!("==== BOOK ONLY, NOT END-TO-END ====");
    println!("Applies already-parsed updates to the order books. Excludes network, JSON parsing, text->number");
    println!("conversion, asset-id lookup and disk. Do not read these numbers as the system's latency.");
    println!();
    println!("machine : {} ({}), {} cores, macOS {}", sysctl("machdep.cpu.brand_string"), sysctl("hw.model"), sysctl("hw.ncpu"), sysctl("kern.osproductversion"));
    println!("build   : release profile, single thread, not pinned to a core, other processes running");
    println!("input   : {} ({} assets, {} events: {} price_change updates, {} snapshots)", path, prep.assets.len(), prep.events.len(), n_change, n_snap);

    // Timer floor: how small a duration can this clock tell apart, and what does one reading cost?
    let mut floor = Vec::with_capacity(1_000_000);
    let mut min_step = u128::MAX;
    for _ in 0..1_000_000 {
        let t = Instant::now();
        let d = t.elapsed().as_nanos();
        floor.push(d as f64);
        if d > 0 {
            min_step = min_step.min(d);
        }
    }
    floor.sort_by(|a, b| a.total_cmp(b));
    println!("timer   : one Instant::now()+elapsed costs p50 {:.0} ns; smallest nonzero step seen {} ns", pct(&floor, 0.5), min_step);
    println!("          => single updates faster than ~{} ns cannot be told apart; the window view below averages this away", min_step);
    println!();

    // warm-up (untimed)
    {
        let mut set = fresh(&prep);
        for e in &prep.events {
            apply(&mut set, &prep, e);
        }
        black_box(set.totals());
    }

    const PASSES: usize = 5;
    const WINDOW: usize = 256;
    let (mut per_event, mut win_pure, mut win_mixed, mut snaps) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut total_ns = 0u128;
    for _ in 0..PASSES {
        let mut set = fresh(&prep);
        // per-event timing for price_change updates and snapshots
        for e in &prep.events {
            match e {
                Ev::Change { .. } => {
                    let t = Instant::now();
                    apply(&mut set, &prep, e);
                    per_event.push(t.elapsed().as_nanos() as f64);
                }
                Ev::Snap { levels, .. } => {
                    let t = Instant::now();
                    apply(&mut set, &prep, e);
                    snaps.push(t.elapsed().as_nanos() as f64 / (levels.len().max(1)) as f64);
                }
                _ => apply(&mut set, &prep, e),
            }
        }
        // window timing: mean cost per event over 256 consecutive events, capture order
        let mut set = fresh(&prep);
        let pass = Instant::now();
        for chunk in prep.events.chunks(WINDOW) {
            let t = Instant::now();
            for e in chunk {
                apply(&mut set, &prep, e);
            }
            let per = t.elapsed().as_nanos() as f64 / chunk.len() as f64;
            if chunk.iter().all(|e| matches!(e, Ev::Change { .. })) { win_pure.push(per) } else { win_mixed.push(per) }
        }
        total_ns += pass.elapsed().as_nanos();
        black_box(set.totals());
    }
    println!("results ({PASSES} timed passes pooled after 1 warm-up pass):");
    line("per update, one at a time*", per_event, "ns");
    line(&format!("{WINDOW}-event windows, updates only"), win_pure, "ns");
    line(&format!("{WINDOW}-event windows incl. a snapshot/reset"), win_mixed, "ns");
    line("per snapshot level (cost / level)", snaps, "ns");
    let throughput = (prep.events.len() * PASSES) as f64 / (total_ns as f64 / 1e9);
    println!("  throughput over whole passes: {:.1} million events/s (includes snapshots, resets)", throughput / 1e6);
    println!("  * quantized to the timer step above (0.0 means 'under one step'); each reading also includes ~one timer cost.");
    println!("    Trust the window rows for typical cost; use the one-at-a-time row only for the tail (p99+, max).");

    // Context only: what the parsing we excluded costs, on the same frames (plain serde_json, unoptimized).
    let mut set = fresh(&prep);
    let mut ctx = Vec::with_capacity(prep.frames.len());
    for f in &prep.frames {
        let t = Instant::now();
        set.apply_frame(f);
        ctx.push(t.elapsed().as_nanos() as f64 / 1000.0);
    }
    println!();
    println!("for scale only (NOT the book): JSON decode + text->number + id lookup + apply, per frame, serde_json as-is:");
    line("per frame, decode+apply (single pass)", ctx, "us");
}
