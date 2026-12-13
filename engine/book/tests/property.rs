//! Property test: the fast book (arrays + bitmaps) must behave exactly like a
//! dead-simple reference book (two ordered maps) for ANY sequence of operations.
//! The reference is written independently and is obviously correct; it is slow
//! and allocates freely, which is the point.

use longshot_book::{Book, Outcome, Side};
use std::collections::BTreeMap;

struct RefBook {
    tick: u32,
    ready: bool,
    bid: BTreeMap<u32, u64>,
    ask: BTreeMap<u32, u64>,
}

impl RefBook {
    fn new(tick: u32) -> Self {
        Self { tick, ready: false, bid: BTreeMap::new(), ask: BTreeMap::new() }
    }

    fn slots(&self) -> u32 {
        10_000 / self.tick - 1
    }

    fn legal(&self, p: u32) -> Result<(), Outcome> {
        if !p.is_multiple_of(self.tick) {
            return Err(Outcome::RejectedOffGrid);
        }
        let k = p / self.tick;
        if k == 0 || k > self.slots() {
            return Err(Outcome::RejectedOutOfRange);
        }
        Ok(())
    }

    fn side(&mut self, s: Side) -> &mut BTreeMap<u32, u64> {
        match s {
            Side::Bid => &mut self.bid,
            Side::Ask => &mut self.ask,
        }
    }

    fn put(&mut self, s: Side, p: u32, size: u64) {
        let m = self.side(s);
        if size == 0 {
            m.remove(&p);
        } else {
            m.insert(p, size);
        }
    }

    fn change(&mut self, s: Side, p: u32, size: u64) -> Outcome {
        if !self.ready {
            return Outcome::RejectedNotReady;
        }
        if let Err(o) = self.legal(p) {
            self.not_ready(); // a rejected update darkens the book
            return o;
        }
        self.put(s, p, size);
        Outcome::Applied
    }

    fn not_ready(&mut self) {
        self.bid.clear();
        self.ask.clear();
        self.ready = false;
    }

    fn begin(&mut self, tick: Option<u32>) {
        self.not_ready();
        if let Some(t) = tick {
            self.tick = t;
        }
    }

    fn snap_level(&mut self, s: Side, p: u32, size: u64) -> Outcome {
        if let Err(o) = self.legal(p) {
            return o;
        }
        if size != 0 {
            self.put(s, p, size);
        }
        Outcome::Applied
    }

    fn finish(&mut self, ok: bool) {
        if ok {
            self.ready = true;
        } else {
            self.not_ready();
        }
    }

    fn bids_best_first(&self) -> Vec<(u32, u64)> {
        self.bid.iter().rev().map(|(&p, &s)| (p, s)).collect()
    }

    fn asks_best_first(&self) -> Vec<(u32, u64)> {
        self.ask.iter().map(|(&p, &s)| (p, s)).collect()
    }
}

const TICKS: [u32; 6] = [1, 10, 50, 100, 250, 1_000];

fn random_price(rng: &mut fastrand::Rng, tick: u32, centre: u32) -> u32 {
    let n = 10_000 / tick - 1;
    match rng.u32(0..100) {
        0..=84 => {
            // legal grid price, clustered so the same levels are hit repeatedly
            let k = (centre as i64 + rng.i32(-12..=12) as i64).clamp(1, n as i64) as u32;
            k * tick
        }
        85..=92 if tick > 1 => rng.u32(1..n) * tick + rng.u32(1..tick), // off-grid
        93..=96 => 0,
        97..=98 => 10_000,
        _ => 10_000 + rng.u32(1..50_000), // beyond 1.00
    }
}

fn random_size(rng: &mut fastrand::Rng) -> u64 {
    match rng.u32(0..100) {
        0..=39 => 0,
        40..=94 => rng.u64(1..=1_000_000_000),
        _ => rng.u64(1..=(1u64 << 50)),
    }
}

fn random_side(rng: &mut fastrand::Rng) -> Side {
    if rng.bool() { Side::Bid } else { Side::Ask }
}

fn assert_same(step: &str, fast: &Book, reference: &RefBook) {
    assert_eq!(fast.is_ready(), reference.ready, "{step}: ready");
    assert_eq!(fast.tick(), reference.tick, "{step}: tick");
    let fb: Vec<_> = fast.levels(Side::Bid).map(|l| (l.price, l.size)).collect();
    let fa: Vec<_> = fast.levels(Side::Ask).map(|l| (l.price, l.size)).collect();
    assert_eq!(fb, reference.bids_best_first(), "{step}: bids");
    assert_eq!(fa, reference.asks_best_first(), "{step}: asks");
    assert_eq!(fast.best_bid().map(|l| (l.price, l.size)), reference.bids_best_first().first().copied(), "{step}: best bid");
    assert_eq!(fast.best_ask().map(|l| (l.price, l.size)), reference.asks_best_first().first().copied(), "{step}: best ask");
    assert_eq!(fast.level_count(Side::Bid) as usize, reference.bid.len(), "{step}: bid count");
}

fn run_one(seed: u64, ops: usize) {
    let mut rng = fastrand::Rng::with_seed(seed);
    let tick = TICKS[rng.usize(0..TICKS.len())];
    let mut fast = Book::new(tick).unwrap();
    let mut reference = RefBook::new(tick);
    let mut applied_somewhere = 0u64;

    for i in 0..ops {
        let tick = fast.tick();
        let n = 10_000 / tick - 1;
        let centre = rng.u32(1..=n.max(1));
        let step = format!("seed {seed} op {i}");
        match rng.u32(0..1000) {
            // 90%: a price_change
            0..=899 => {
                let (s, p, z) = (random_side(&mut rng), random_price(&mut rng, tick, centre), random_size(&mut rng));
                let (a, b) = (fast.apply_change(s, p, z), reference.change(s, p, z));
                assert_eq!(a, b, "{step}: outcome of change {s:?} {p} {z}");
                applied_somewhere += u64::from(a == Outcome::Applied);
            }
            // 6%: a full snapshot, sometimes with a refused level, sometimes with a new tick
            900..=959 => {
                let new_tick = (rng.u32(0..4) == 0).then(|| TICKS[rng.usize(0..TICKS.len())]);
                fast.begin_snapshot(new_tick);
                reference.begin(new_tick);
                let t = new_tick.unwrap_or(tick);
                let cn = rng.u32(1..=(10_000 / t - 1).max(1));
                let mut all_ok = true;
                for _ in 0..rng.usize(0..40) {
                    let (s, p, z) = (random_side(&mut rng), random_price(&mut rng, t, cn), random_size(&mut rng));
                    let (a, b) = (fast.snapshot_level(s, p, z), reference.snap_level(s, p, z));
                    assert_eq!(a, b, "{step}: snapshot level {s:?} {p} {z}");
                    all_ok &= a == Outcome::Applied;
                }
                fast.finish_snapshot(all_ok);
                reference.finish(all_ok);
            }
            // 2%: venue announces a tick change
            960..=979 => {
                let t = (rng.u32(0..10) != 0).then(|| TICKS[rng.usize(0..TICKS.len())]);
                fast.tick_size_change(t);
                reference.not_ready();
                if let Some(t) = t {
                    reference.tick = t;
                }
            }
            // 2%: reconnect
            _ => {
                fast.mark_not_ready();
                reference.not_ready();
            }
        }
        assert_same(&step, &fast, &reference);
        if i % 40 == 0 {
            fast.check_invariants().unwrap_or_else(|e| panic!("{step}: {e}"));
        }
    }
    fast.check_invariants().unwrap();
    assert!(applied_somewhere > 0, "seed {seed}: the run exercised nothing");
}

#[test]
fn fast_book_equals_the_reference_book_over_random_sequences() {
    for seed in 0..300 {
        run_one(seed, 3_000);
    }
}

#[test]
fn long_sequences_on_the_finest_grid() {
    // tick 0.0001 = 9999 slots = 157 bitmap words: many word boundaries.
    let mut rng = fastrand::Rng::with_seed(99);
    let mut fast = Book::new(1).unwrap();
    let mut reference = RefBook::new(1);
    fast.begin_snapshot(None);
    reference.begin(None);
    fast.finish_snapshot(true);
    reference.finish(true);
    for i in 0..60_000 {
        let (s, p, z) = (random_side(&mut rng), rng.u32(1..=9_999), if rng.u32(0..3) == 0 { 0 } else { rng.u64(1..1000) });
        assert_eq!(fast.apply_change(s, p, z), reference.change(s, p, z));
        if i % 500 == 0 {
            assert_same(&format!("fine op {i}"), &fast, &reference);
            fast.check_invariants().unwrap();
        }
    }
    assert_same("fine end", &fast, &reference);
}
