//! Exact order-book bookkeeping. No prediction, no floats, no I/O.
//!
//! * [`fixed`]  - exact decimal <-> integer conversion (prices 1e-4, sizes 1e-6)
//! * [`book`]   - one market-outcome's book: tick-aware arrays + bitmaps
//! * [`set`]    - all books of a run; interns long asset ids to small integers
//! * [`fast`]   - allocation-free frame reader (falls back to `decode` on anything unusual)
//! * [`decode`] - venue JSON frames -> typed messages -> book updates
//! * [`pipeline`] - network task -> bounded ring -> one book-owner thread
//! * [`race`]   - fair parser-race harness for Level 3 (setup only)
//!
//! Ownership rule: every book has exactly one owner (the [`set::BookSet`]) and
//! all mutation goes through `&mut`, so there are no locks anywhere.

pub mod book;
pub mod decode;
pub mod fast;
pub mod fixed;
pub mod pipeline;
pub mod race;
pub mod set;
mod targeted;

pub use book::{Book, Counters, Outcome, Side};
pub use set::BookSet;
