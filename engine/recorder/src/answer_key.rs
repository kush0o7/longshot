//! The answer key. The book is bookkeeping, so we can grade it against the
//! venue's own statements in the same recording:
//!
//! 1. every mid-stream `book` snapshot is compared, level for level, with the
//!    book we had built from the deltas before it arrived;
//! 2. every `price_change` carries the venue's `best_bid` / `best_ask`; after
//!    applying the message we compare our best prices with those.
//!
//! The venue writes "no bids" as `best_bid: "0"` and "no asks" as
//! `best_ask: "1"`. We accept exactly those two sentinels for an empty side,
//! and we COUNT how often that rescue was needed, so it is never silent.

use crate::bookreplay::{replay, Observer};
use longshot_book::decode::{Msg, WChange};
use longshot_book::fixed::{format_price, parse_price, parse_size, PRICE_SCALE};
use longshot_book::{BookSet, Side};
use longshot_common::replay::Capture;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

/// How many further messages for the same asset we wait for our book to reach
/// the venue's claimed best price before calling a disagreement unexplained.
pub const MAX_WAIT: usize = 5;

#[derive(Debug, Default)]
pub struct Report {
    /// Opening snapshots: our book was empty, nothing to compare against.
    pub initial_snapshots: u64,
    pub snapshots_compared: u64,
    pub snapshots_matched: u64,
    pub best_compared: u64,
    pub best_matched_exact: u64,
    pub best_matched_via_empty_sentinel: u64,
    /// Raw disagreements with the venue's `best_*` fields.
    pub best_mismatched: u64,
    /// ...of which our book reached the venue's claimed value within
    /// `MAX_WAIT` later messages for that asset: the venue's summary ran
    /// ahead of its own level stream, and our levels were right.
    /// Index = how many messages later (1..=MAX_WAIT; index 0 unused).
    pub resolved_after: [u64; MAX_WAIT + 1],
    /// Longest wait (ms) between a disagreement and the message that resolved it.
    pub max_lag_ms: u64,
    /// ...of which our book did NOT converge in time (or the capture ended
    /// first). These are the real worry.
    pub mismatch_unexplained: u64,
    pub best_skipped_not_ready: u64,
    pub best_unparseable: u64,
    pub examples: Vec<String>,
}

impl Report {
    /// What fails the check: snapshot disagreements and unexplained best-price disagreements.
    pub fn mismatches(&self) -> u64 {
        (self.snapshots_compared - self.snapshots_matched) + self.mismatch_unexplained
    }
}

/// The venue's claim for an asset that disagreed with us, waiting to be reached.
struct Pending {
    bid: u32,
    ask: u32,
    waited: usize,
    since_mono_ns: u64,
}

struct Key {
    r: Report,
    pending: HashMap<u32, Vec<Pending>>,
}

fn venue_levels(m: &Msg<'_>) -> Option<(BTreeMap<u32, u64>, BTreeMap<u32, u64>)> {
    let Msg::Book { bids, asks, .. } = m else { return None };
    let conv = |ls: &[longshot_book::decode::WLevel<'_>]| -> Option<BTreeMap<u32, u64>> {
        let mut out = BTreeMap::new();
        for l in ls {
            let (p, s) = (parse_price(l.price)?, parse_size(l.size)?);
            if s != 0 {
                out.insert(p, s);
            }
        }
        Some(out)
    };
    Some((conv(bids)?, conv(asks)?))
}

impl Key {
    fn note(&mut self, s: String) {
        if self.r.examples.len() < 8 {
            self.r.examples.push(s);
        }
    }
}

impl Observer for Key {
    fn before_snapshot(&mut self, set: &BookSet, msg: &Msg<'_>, _mono_ns: u64) {
        let Msg::Book { asset, .. } = msg else { return };
        let Some(id) = set.id_of(asset) else { return };
        if let Some(p) = self.pending.remove(&id) {
            self.r.mismatch_unexplained += p.len() as u64; // a snapshot arrived before the book converged
        }
        let book = set.book(id);
        if !book.is_ready() {
            self.r.initial_snapshots += 1;
            return;
        }
        let Some((vb, va)) = venue_levels(msg) else { return };
        let ours = |side| -> BTreeMap<u32, u64> { book.levels(side).map(|l| (l.price, l.size)).collect() };
        self.r.snapshots_compared += 1;
        if ours(Side::Bid) == vb && ours(Side::Ask) == va {
            self.r.snapshots_matched += 1;
        } else {
            let (ob, oa) = (ours(Side::Bid), ours(Side::Ask));
            self.note(format!(
                "snapshot mismatch for ...{}: bids ours {} vs venue {}, asks ours {} vs venue {}",
                &asset[asset.len().saturating_sub(8)..],
                ob.len(),
                vb.len(),
                oa.len(),
                va.len()
            ));
        }
    }

    fn after_price_change(&mut self, set: &BookSet, changes: &[WChange<'_>], mono_ns: u64) {
        // If an asset appears twice in one message, the last entry is the venue's final word.
        let mut last: Vec<&WChange<'_>> = Vec::new();
        for c in changes {
            if let Some(slot) = last.iter_mut().find(|x| x.asset_id == c.asset_id) {
                *slot = c;
            } else {
                last.push(c);
            }
        }
        for c in last {
            let Some(id) = set.id_of(c.asset_id) else { continue };
            let book = set.book(id);
            if !book.is_ready() {
                self.r.best_skipped_not_ready += 1;
                if let Some(p) = self.pending.remove(&id) {
                    self.r.mismatch_unexplained += p.len() as u64;
                }
                continue;
            }
            let ours_bid = book.best_bid().map_or(0, |l| l.price);
            let ours_ask = book.best_ask().map_or(PRICE_SCALE, |l| l.price);
            // Earlier disagreements on this asset get MAX_WAIT messages to be reached.
            if let Some(list) = self.pending.get_mut(&id) {
                let mut keep = Vec::new();
                for mut p in list.drain(..) {
                    p.waited += 1;
                    if (p.bid, p.ask) == (ours_bid, ours_ask) {
                        self.r.resolved_after[p.waited.min(MAX_WAIT)] += 1;
                        self.r.max_lag_ms = self.r.max_lag_ms.max(mono_ns.saturating_sub(p.since_mono_ns) / 1_000_000);
                    } else if p.waited >= MAX_WAIT {
                        self.r.mismatch_unexplained += 1;
                    } else {
                        keep.push(p);
                    }
                }
                *list = keep;
            }
            let (Some(vb), Some(va)) = (c.best_bid.and_then(parse_price), c.best_ask.and_then(parse_price)) else {
                self.r.best_unparseable += 1;
                continue;
            };
            self.r.best_compared += 1;
            let (mut via_sentinel, mut ok) = (false, true);
            match book.best_bid().map(|l| l.price) {
                Some(p) => ok &= p == vb,
                None => {
                    ok &= vb == 0;
                    via_sentinel = true;
                }
            }
            match book.best_ask().map(|l| l.price) {
                Some(p) => ok &= p == va,
                None => {
                    ok &= va == PRICE_SCALE;
                    via_sentinel = true;
                }
            }
            if !ok {
                self.r.best_mismatched += 1;
                self.pending.entry(id).or_default().push(Pending { bid: vb, ask: va, waited: 0, since_mono_ns: mono_ns });
                let (ob, oa) = (book.best_bid().map(|l| format_price(l.price)), book.best_ask().map(|l| format_price(l.price)));
                self.note(format!(
                    "best mismatch for ...{}: ours bid {:?} ask {:?}, venue bid {} ask {}",
                    &c.asset_id[c.asset_id.len().saturating_sub(8)..],
                    ob,
                    oa,
                    format_price(vb),
                    format_price(va)
                ));
            } else if via_sentinel {
                self.r.best_matched_via_empty_sentinel += 1;
            } else {
                self.r.best_matched_exact += 1;
            }
        }
    }
}

pub struct Graded {
    pub report: Report,
    pub text: String,
}

pub fn grade(cap: &Capture) -> Graded {
    let mut key = Key { r: Report::default(), pending: HashMap::new() };
    let ends = replay(cap, &mut key);
    let mut r = key.r;
    // The capture ended before these could resolve.
    r.mismatch_unexplained += key.pending.values().map(|v| v.len() as u64).sum::<u64>();
    let mut o = String::new();
    let pct = |a: u64, b: u64| if b == 0 { "n/a".to_string() } else { format!("{:.3}%", 100.0 * a as f64 / b as f64) };
    let _ = writeln!(o, "Answer key: our book vs the venue's own statements");
    let usable: Vec<_> = ends.iter().filter(|e| !e.set.is_empty()).collect();
    let _ = writeln!(o, "  process runs replayed:        {} (skipped {} with no asset list: recorded by an older recorder version)", usable.len(), ends.len() - usable.len());
    let _ = writeln!(o, "  opening snapshots (nothing to compare yet): {}", r.initial_snapshots);
    let _ = writeln!(o, "  mid-stream snapshots compared: {}  matched exactly: {} ({})", r.snapshots_compared, r.snapshots_matched, pct(r.snapshots_matched, r.snapshots_compared));
    let best_ok = r.best_matched_exact + r.best_matched_via_empty_sentinel;
    let _ = writeln!(o, "  best bid/ask checks (after each price_change message): {}", r.best_compared);
    let _ = writeln!(o, "      matched:                          {} ({})", best_ok, pct(best_ok, r.best_compared));
    let _ = writeln!(o, "        of which both sides non-empty:  {}", r.best_matched_exact);
    let _ = writeln!(o, "        of which an empty side matched the venue's '0'/'1' sentinel: {}", r.best_matched_via_empty_sentinel);
    let _ = writeln!(o, "      DISAGREED with the venue's best_*: {} ({})", r.best_mismatched, pct(r.best_mismatched, r.best_compared));
    let resolved: u64 = r.resolved_after.iter().sum();
    let dist: Vec<String> = (1..=MAX_WAIT).filter(|&n| r.resolved_after[n] > 0).map(|n| format!("{} after {n} msg", r.resolved_after[n])).collect();
    let _ = writeln!(o, "        explained, our levels reached the venue's claimed best within {MAX_WAIT} later messages (venue's summary ran ahead of its own level stream): {resolved}  [{}; longest wait {} ms]", dist.join(", "), r.max_lag_ms);
    let _ = writeln!(o, "        NOT explained:                  {}", r.mismatch_unexplained);
    let _ = writeln!(o, "      skipped (book not ready):         {}", r.best_skipped_not_ready);
    let _ = writeln!(o, "      skipped (venue best unparseable): {}", r.best_unparseable);
    let (mut t, mut frames, mut bad, mut unk, mut perr) = (longshot_book::Counters::default(), 0, 0, 0, 0);
    for e in usable {
        t.add(&e.set.totals());
        frames += e.set.counters.frames;
        bad += e.set.counters.bad_values;
        unk += e.set.counters.unknown_asset;
        perr += e.set.counters.parse_errors;
    }
    let _ = writeln!(o, "  book bookkeeping: frames {frames}, applied {}, snapshots {}, bad snapshots {}", t.applied, t.snapshots, t.bad_snapshots);
    let _ = writeln!(
        o,
        "  refused: off-grid {}, out-of-range {}, not-ready {}, unparseable values {bad}, unknown assets {unk}, frame parse errors {perr}",
        t.rejected_off_grid, t.rejected_out_of_range, t.rejected_not_ready
    );
    let _ = writeln!(o, "  tick changes seen: {}", t.tick_changes);
    for e in &r.examples {
        let _ = writeln!(o, "  example: {e}");
    }
    Graded { report: r, text: o }
}
