//! All the books of one run, owned in one place.
//!
//! The venue names an outcome with a 77-digit decimal string. We turn each
//! into a small integer ONCE (`intern`, at subscribe time) and from then on
//! books are plain `Vec` slots, so the update path never allocates, hashes a
//! long id, or takes a lock. One `BookSet` is owned by one thread; `&mut self`
//! is the only way in.

use crate::book::{Book, Counters, Outcome, Side};
use std::collections::HashMap;

/// Counters about the input rather than about one book.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SetCounters {
    pub frames: u64,
    /// A frame that was not JSON we understand.
    pub parse_errors: u64,
    /// A price/size/side/tick string we refused to convert exactly.
    pub bad_values: u64,
    /// An update for an asset we never subscribed to (or never interned).
    pub unknown_asset: u64,
    /// "A frame naming this asset was dropped upstream" notices applied.
    pub upstream_drop_notices: u64,
    /// Frames the allocation-free reader declined (unusual shape) and the reference parser handled.
    pub fast_fallbacks: u64,
    /// Frames read by the price_change stencil.
    pub targeted_hits: u64,
    /// price_change frames the stencil declined (read by the general reader instead).
    pub targeted_declined: u64,
}

pub struct BookSet {
    names: Vec<Box<str>>,
    index: HashMap<Box<str>, u32>,
    books: Vec<Book>,
    pub counters: SetCounters,
    pub(crate) scratch: crate::fast::Scratch,
    /// Try the price_change stencil first (default true; switchable for benchmarks).
    pub targeted: bool,
}

impl Default for BookSet {
    fn default() -> Self {
        Self::new()
    }
}

impl BookSet {
    pub fn new() -> Self {
        Self { names: Vec::new(), index: HashMap::new(), books: Vec::new(), counters: SetCounters::default(), scratch: crate::fast::Scratch::default(), targeted: true }
    }

    /// Register an asset (idempotent). Allocates; call at subscribe time, not
    /// per update. `default_tick` is used until a snapshot says otherwise.
    pub fn intern(&mut self, asset: &str, default_tick: u32) -> Option<u32> {
        if let Some(&id) = self.index.get(asset) {
            return Some(id);
        }
        let book = Book::new(default_tick)?;
        let id = self.books.len() as u32;
        self.books.push(book);
        self.names.push(asset.into());
        self.index.insert(asset.into(), id);
        Some(id)
    }

    /// Look up without allocating.
    pub fn id_of(&self, asset: &str) -> Option<u32> {
        self.index.get(asset).copied()
    }

    pub fn len(&self) -> usize {
        self.books.len()
    }

    pub fn is_empty(&self) -> bool {
        self.books.is_empty()
    }

    pub fn name(&self, id: u32) -> &str {
        &self.names[id as usize]
    }

    pub(crate) fn books_mut(&mut self) -> &mut [Book] {
        &mut self.books
    }

    pub fn book(&self, id: u32) -> &Book {
        &self.books[id as usize]
    }

    pub fn book_mut(&mut self, id: u32) -> &mut Book {
        &mut self.books[id as usize]
    }

    /// After a reconnect nothing we hold can be trusted: every book is emptied
    /// and refuses updates until its own fresh snapshot arrives.
    pub fn mark_all_not_ready(&mut self) {
        for b in &mut self.books {
            b.mark_not_ready();
        }
    }

    pub fn ready_count(&self) -> usize {
        self.books.iter().filter(|b| b.is_ready()).count()
    }

    /// Sum of every book's counters.
    pub fn totals(&self) -> Counters {
        let mut t = Counters::default();
        for b in &self.books {
            t.add(&b.counters);
        }
        t
    }

    /// A frame naming this asset was lost upstream: its book may now hold a
    /// stale level, so it goes dark until its next snapshot. Returns false if
    /// the asset is unknown.
    pub fn darken_asset(&mut self, asset: &str) -> bool {
        self.counters.upstream_drop_notices += 1;
        match self.id_of(asset) {
            Some(id) => {
                self.books[id as usize].darken();
                true
            }
            None => false,
        }
    }

    /// The hot path: one level update on an already-resolved book.
    #[inline]
    pub fn apply_change(&mut self, id: u32, side: Side, price: u32, size: u64) -> Outcome {
        self.books[id as usize].apply_change(side, price, size)
    }
}
