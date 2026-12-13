//! One order book (one outcome token).
//!
//! Price level `p` (in 1e-4 units) lives at index `p / tick - 1` of a fixed
//! array per side: 99 slots for a 0.01 tick, 999 for 0.001. A bitmap with one
//! bit per level says which slots are non-empty, so when the best level
//! empties the next best is found with `leading_zeros` / `trailing_zeros`
//! instead of scanning prices. The book never depends on input order.
//!
//! Allocation: `Book::new` and a change of tick allocate (rare, structural).
//! Every per-update call (`apply_change`, `snapshot_level`, `clear`, queries)
//! allocates nothing.

use crate::fixed::{valid_tick, PRICE_SCALE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Bid,
    Ask,
}

/// What happened to one update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Applied,
    /// Price is not a whole number of ticks. Never rounded; counted. The book
    /// goes dark (not ready) until its next fresh snapshot.
    RejectedOffGrid,
    /// Price is 0, 1.00 or beyond. Counted. The book goes dark like above.
    RejectedOutOfRange,
    /// The book has no trustworthy snapshot yet. Counted, not applied.
    RejectedNotReady,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub applied: u64,
    /// Removals of a level that was not there (harmless, but worth knowing).
    pub removed_missing: u64,
    pub rejected_off_grid: u64,
    pub rejected_out_of_range: u64,
    pub rejected_not_ready: u64,
    /// An update whose number/side text we could not convert exactly.
    pub rejected_bad_value: u64,
    /// Times a READY book was darkened because an update for it was rejected.
    pub went_dark: u64,
    pub snapshots: u64,
    /// Snapshots that contained something we refused; the book stays not-ready.
    pub bad_snapshots: u64,
    pub tick_changes: u64,
}

impl Counters {
    pub fn add(&mut self, o: &Counters) {
        self.applied += o.applied;
        self.removed_missing += o.removed_missing;
        self.rejected_off_grid += o.rejected_off_grid;
        self.rejected_out_of_range += o.rejected_out_of_range;
        self.rejected_not_ready += o.rejected_not_ready;
        self.rejected_bad_value += o.rejected_bad_value;
        self.went_dark += o.went_dark;
        self.snapshots += o.snapshots;
        self.bad_snapshots += o.bad_snapshots;
        self.tick_changes += o.tick_changes;
    }

    pub fn rejected(&self) -> u64 {
        self.rejected_off_grid + self.rejected_out_of_range + self.rejected_not_ready + self.rejected_bad_value
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level {
    /// Price in 1e-4 units.
    pub price: u32,
    /// Size in 1e-6 share units. Never 0 for a level that exists.
    pub size: u64,
}

#[derive(Debug, Clone)]
struct Half {
    is_bid: bool,
    sizes: Vec<u64>,
    bits: Vec<u64>,
    /// Index of the best non-empty level: highest for bids, lowest for asks.
    best: Option<u32>,
}

impl Half {
    fn new(is_bid: bool, n: usize) -> Self {
        Self { is_bid, sizes: vec![0; n], bits: vec![0; n.div_ceil(64)], best: None }
    }

    /// Highest set index strictly below `idx`.
    fn prev_set(&self, idx: u32) -> Option<u32> {
        let mut w = (idx >> 6) as usize;
        let below = (1u64 << (idx & 63)).wrapping_sub(1); // bits under `idx` in this word
        let mut word = self.bits[w] & below;
        loop {
            if word != 0 {
                return Some((w as u32) * 64 + 63 - word.leading_zeros());
            }
            if w == 0 {
                return None;
            }
            w -= 1;
            word = self.bits[w];
        }
    }

    /// Lowest set index strictly above `idx`.
    fn next_set(&self, idx: u32) -> Option<u32> {
        let mut w = (idx >> 6) as usize;
        let bit = idx & 63;
        let mut word = if bit == 63 { 0 } else { self.bits[w] & (!0u64 << (bit + 1)) };
        loop {
            if word != 0 {
                return Some((w as u32) * 64 + word.trailing_zeros());
            }
            w += 1;
            if w >= self.bits.len() {
                return None;
            }
            word = self.bits[w];
        }
    }

    /// Next level further from the top of the book than `idx`.
    fn step_away(&self, idx: u32) -> Option<u32> {
        if self.is_bid { self.prev_set(idx) } else { self.next_set(idx) }
    }

    /// Returns true if a level was actually changed.
    fn set(&mut self, idx: u32, size: u64) -> bool {
        let (w, b) = ((idx >> 6) as usize, 1u64 << (idx & 63));
        if size == 0 {
            if self.bits[w] & b == 0 {
                return false;
            }
            self.bits[w] &= !b;
            self.sizes[idx as usize] = 0;
            if self.best == Some(idx) {
                self.best = self.step_away(idx);
            }
        } else {
            self.bits[w] |= b;
            self.sizes[idx as usize] = size;
            self.best = Some(match self.best {
                None => idx,
                Some(c) if self.is_bid => c.max(idx),
                Some(c) => c.min(idx),
            });
        }
        true
    }

    /// Empty the side by visiting only populated levels.
    fn clear(&mut self) {
        for w in 0..self.bits.len() {
            let mut word = self.bits[w];
            while word != 0 {
                let i = word.trailing_zeros() as usize;
                self.sizes[w * 64 + i] = 0;
                word &= word - 1;
            }
            self.bits[w] = 0;
        }
        self.best = None;
    }

    fn count(&self) -> u32 {
        self.bits.iter().map(|w| w.count_ones()).sum()
    }
}

#[derive(Debug, Clone)]
pub struct Book {
    tick: u32,
    n: u32,
    ready: bool,
    bid: Half,
    ask: Half,
    pub counters: Counters,
}

impl Book {
    /// `tick` in price units (0.01 = 100, 0.001 = 10). `None` if not a legal tick.
    pub fn new(tick: u32) -> Option<Book> {
        if !valid_tick(tick) {
            return None;
        }
        let n = PRICE_SCALE / tick - 1;
        Some(Book {
            tick,
            n,
            ready: false,
            bid: Half::new(true, n as usize),
            ask: Half::new(false, n as usize),
            counters: Counters::default(),
        })
    }

    pub fn tick(&self) -> u32 {
        self.tick
    }

    pub fn slots(&self) -> u32 {
        self.n
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    fn half(&self, side: Side) -> &Half {
        match side {
            Side::Bid => &self.bid,
            Side::Ask => &self.ask,
        }
    }

    fn index(&self, price: u32) -> Result<u32, Outcome> {
        if !price.is_multiple_of(self.tick) {
            return Err(Outcome::RejectedOffGrid);
        }
        let k = price / self.tick;
        if k == 0 || k > self.n {
            return Err(Outcome::RejectedOutOfRange);
        }
        Ok(k - 1)
    }

    fn price_of(&self, idx: u32) -> u32 {
        (idx + 1) * self.tick
    }

    /// Empty both sides and refuse updates until a snapshot completes.
    /// Stale levels must never be readable.
    pub fn mark_not_ready(&mut self) {
        self.bid.clear();
        self.ask.clear();
        self.ready = false;
    }

    /// Change the price grid. Allocates (structural, rare). The old levels are
    /// dropped, never rescaled, and the book is not ready. Returns false (and
    /// changes nothing but readiness) if `tick` is illegal.
    fn regrid(&mut self, tick: u32) -> bool {
        self.mark_not_ready();
        if tick == self.tick {
            return true;
        }
        match Book::new(tick) {
            Some(fresh) => {
                self.tick = fresh.tick;
                self.n = fresh.n;
                self.bid = fresh.bid;
                self.ask = fresh.ask;
                true
            }
            None => false,
        }
    }

    /// The venue says the tick changed. Clear, mark not ready, wait for a snapshot.
    pub fn tick_size_change(&mut self, new_tick: Option<u32>) {
        self.counters.tick_changes += 1;
        match new_tick {
            Some(t) => {
                self.regrid(t);
            }
            None => self.mark_not_ready(),
        }
    }

    // ---- snapshots -------------------------------------------------------

    /// Start a snapshot: clear, adopt `tick` if given (snapshots carry the
    /// current tick), and stay not-ready until `finish_snapshot(true)`.
    pub fn begin_snapshot(&mut self, tick: Option<u32>) -> bool {
        match tick {
            Some(t) => self.regrid(t),
            None => {
                self.mark_not_ready();
                true
            }
        }
    }

    /// Add one level of a snapshot. Zero-size levels are skipped (no such level).
    pub fn snapshot_level(&mut self, side: Side, price: u32, size: u64) -> Outcome {
        let idx = match self.index(price) {
            Ok(i) => i,
            Err(o) => {
                match o {
                    Outcome::RejectedOffGrid => self.counters.rejected_off_grid += 1,
                    _ => self.counters.rejected_out_of_range += 1,
                }
                return o;
            }
        };
        if size != 0 {
            match side {
                Side::Bid => self.bid.set(idx, size),
                Side::Ask => self.ask.set(idx, size),
            };
        }
        Outcome::Applied
    }

    /// `ok` = every level of the snapshot was accepted. A snapshot with a
    /// refused level leaves the book not-ready (it would be incomplete).
    pub fn finish_snapshot(&mut self, ok: bool) {
        if ok {
            self.ready = true;
            self.counters.snapshots += 1;
        } else {
            self.mark_not_ready();
            self.counters.bad_snapshots += 1;
        }
    }

    // ---- deltas ----------------------------------------------------------

    /// An update for this book arrived that we cannot trust (unparseable text).
    /// We cannot know what it would have changed, so a ready book goes dark.
    pub fn reject_bad_value(&mut self) {
        self.counters.rejected_bad_value += 1;
        self.darken();
    }

    /// A silently stale level is worse than a dark book: it can leak into
    /// research. So a rejected update empties the book and it refuses updates
    /// until its next fresh snapshot.
    pub fn darken(&mut self) {
        if self.ready {
            self.counters.went_dark += 1;
        }
        self.mark_not_ready();
    }

    /// Set the total size at a price level (size 0 removes it). This is the
    /// venue's `price_change` semantics: the size is the NEW TOTAL, not a delta
    /// (verified against the real capture, see the answer-key check).
    ///
    /// A rejected price (off the grid, or out of range) is counted and darkens
    /// the book: the venue believes the level changed, we could not apply it,
    /// so what we hold may be stale.
    pub fn apply_change(&mut self, side: Side, price: u32, size: u64) -> Outcome {
        if !self.ready {
            self.counters.rejected_not_ready += 1;
            return Outcome::RejectedNotReady;
        }
        let idx = match self.index(price) {
            Ok(i) => i,
            Err(o) => {
                match o {
                    Outcome::RejectedOffGrid => self.counters.rejected_off_grid += 1,
                    _ => self.counters.rejected_out_of_range += 1,
                }
                self.darken();
                return o;
            }
        };
        let changed = match side {
            Side::Bid => self.bid.set(idx, size),
            Side::Ask => self.ask.set(idx, size),
        };
        self.counters.applied += 1;
        if !changed {
            self.counters.removed_missing += 1;
        }
        Outcome::Applied
    }

    // ---- queries ---------------------------------------------------------

    pub fn best_bid(&self) -> Option<Level> {
        self.bid.best.map(|i| Level { price: self.price_of(i), size: self.bid.sizes[i as usize] })
    }

    pub fn best_ask(&self) -> Option<Level> {
        self.ask.best.map(|i| Level { price: self.price_of(i), size: self.ask.sizes[i as usize] })
    }

    pub fn level_count(&self, side: Side) -> u32 {
        self.half(side).count()
    }

    /// Levels best-first (bids high to low, asks low to high). No allocation.
    pub fn levels(&self, side: Side) -> Levels<'_> {
        Levels { book: self, half: self.half(side), next: self.half(side).best }
    }

    /// Recompute everything from the raw arrays and compare with the cached
    /// best/bitmaps. For tests.
    pub fn check_invariants(&self) -> Result<(), String> {
        for h in [&self.bid, &self.ask] {
            let mut first: Option<u32> = None;
            let mut last: Option<u32> = None;
            for (i, &s) in h.sizes.iter().enumerate() {
                let bit = h.bits[i >> 6] >> (i & 63) & 1 == 1;
                if bit != (s != 0) {
                    return Err(format!("bitmap/size disagree at {i}"));
                }
                if s != 0 {
                    first.get_or_insert(i as u32);
                    last = Some(i as u32);
                }
            }
            let want = if h.is_bid { last } else { first };
            if want != h.best {
                return Err(format!("cached best {:?} != recomputed {:?} (bid={})", h.best, want, h.is_bid));
            }
            if h.sizes.len() != self.n as usize {
                return Err("array length != n".into());
            }
        }
        Ok(())
    }
}

pub struct Levels<'a> {
    book: &'a Book,
    half: &'a Half,
    next: Option<u32>,
}

impl Iterator for Levels<'_> {
    type Item = Level;
    fn next(&mut self) -> Option<Level> {
        let i = self.next?;
        self.next = self.half.step_away(i);
        Some(Level { price: self.book.price_of(i), size: self.half.sizes[i as usize] })
    }
}
