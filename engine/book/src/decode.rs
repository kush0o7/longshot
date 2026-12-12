//! Venue JSON -> typed messages -> book updates.
//!
//! Wire format (Polymarket market channel): every number is a decimal STRING.
//! A frame is either one JSON object or an array of objects (the opening
//! snapshot is an array of `book`s). Parsing borrows from the input buffer, so
//! the only allocations are the small `Vec`s of levels. (This file is the
//! Level 3 parser-race battlefield; it is deliberately plain serde_json today.)

use crate::book::{Outcome, Side};
use crate::fixed::{parse_price, parse_size, parse_tick};
use crate::set::BookSet;
use serde::Deserialize;

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct WLevel<'a> {
    #[serde(borrow)]
    pub price: &'a str,
    #[serde(borrow)]
    pub size: &'a str,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct WChange<'a> {
    #[serde(borrow)]
    pub asset_id: &'a str,
    #[serde(borrow)]
    pub price: &'a str,
    #[serde(borrow)]
    pub size: &'a str,
    #[serde(borrow)]
    pub side: &'a str,
    #[serde(borrow, default)]
    pub best_bid: Option<&'a str>,
    #[serde(borrow, default)]
    pub best_ask: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct Wire<'a> {
    #[serde(borrow, default)]
    event_type: Option<&'a str>,
    #[serde(borrow, default)]
    asset_id: Option<&'a str>,
    #[serde(borrow, default)]
    tick_size: Option<&'a str>,
    #[serde(borrow, default)]
    new_tick_size: Option<&'a str>,
    #[serde(borrow, default)]
    bids: Option<Vec<WLevel<'a>>>,
    #[serde(borrow, default)]
    asks: Option<Vec<WLevel<'a>>>,
    #[serde(borrow, default)]
    price_changes: Option<Vec<WChange<'a>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg<'a> {
    Book { asset: &'a str, tick: Option<&'a str>, bids: Vec<WLevel<'a>>, asks: Vec<WLevel<'a>> },
    PriceChange { changes: Vec<WChange<'a>> },
    TickSizeChange { asset: &'a str, new_tick: &'a str },
    /// A well-formed event we do not use (`last_trade_price`, `best_bid_ask`, ...).
    Other,
    /// A known event type missing a field we need.
    Malformed(&'static str),
}

impl<'a> From<Wire<'a>> for Msg<'a> {
    fn from(w: Wire<'a>) -> Self {
        match w.event_type {
            Some("book") => match w.asset_id {
                Some(asset) => Msg::Book {
                    asset,
                    tick: w.tick_size,
                    bids: w.bids.unwrap_or_default(),
                    asks: w.asks.unwrap_or_default(),
                },
                None => Msg::Malformed("book without asset_id"),
            },
            Some("price_change") => match w.price_changes {
                Some(changes) => Msg::PriceChange { changes },
                None => Msg::Malformed("price_change without price_changes"),
            },
            Some("tick_size_change") => match (w.asset_id, w.new_tick_size) {
                (Some(asset), Some(new_tick)) => Msg::TickSizeChange { asset, new_tick },
                _ => Msg::Malformed("tick_size_change without asset_id/new_tick_size"),
            },
            _ => Msg::Other,
        }
    }
}

/// Decode one frame (object or array of objects).
pub fn decode(payload: &[u8]) -> Result<Vec<Msg<'_>>, serde_json::Error> {
    let first = payload.iter().find(|b| !b.is_ascii_whitespace()).copied();
    if first == Some(b'[') {
        let wires: Vec<Wire<'_>> = serde_json::from_slice(payload)?;
        Ok(wires.into_iter().map(Msg::from).collect())
    } else {
        let w: Wire<'_> = serde_json::from_slice(payload)?;
        Ok(vec![Msg::from(w)])
    }
}

fn side_of(s: &str) -> Option<Side> {
    match s {
        "BUY" => Some(Side::Bid),
        "SELL" => Some(Side::Ask),
        _ => None,
    }
}

impl BookSet {
    /// Decode a frame and apply every message in it. Never panics, never
    /// guesses: anything it cannot convert exactly is counted and skipped.
    pub fn apply_frame(&mut self, payload: &[u8]) {
        self.counters.frames += 1;
        match decode(payload) {
            Ok(msgs) => {
                for m in &msgs {
                    self.apply_msg(m);
                }
            }
            Err(_) => self.counters.parse_errors += 1,
        }
    }

    pub fn apply_msg(&mut self, m: &Msg<'_>) {
        match m {
            Msg::Book { asset, tick, bids, asks } => self.apply_snapshot(asset, *tick, bids, asks),
            Msg::PriceChange { changes } => {
                for c in changes {
                    self.apply_wire_change(c);
                }
            }
            Msg::TickSizeChange { asset, new_tick } => {
                let Some(id) = self.id_of(asset) else {
                    self.counters.unknown_asset += 1;
                    return;
                };
                let t = parse_tick(new_tick);
                if t.is_none() {
                    self.counters.bad_values += 1;
                }
                // Rule: clear, mark not-ready, wait for a fresh snapshot. Never rescale.
                self.book_mut(id).tick_size_change(t);
            }
            Msg::Malformed(_) => self.counters.parse_errors += 1,
            Msg::Other => {}
        }
    }

    fn apply_snapshot(&mut self, asset: &str, tick: Option<&str>, bids: &[WLevel<'_>], asks: &[WLevel<'_>]) {
        let Some(id) = self.id_of(asset) else {
            self.counters.unknown_asset += 1;
            return;
        };
        let mut bad = 0u64;
        let tick_units = match tick {
            None => None, // mid-stream snapshots carry no tick: keep the one we have
            Some(t) => match parse_tick(t) {
                Some(u) => Some(u),
                None => {
                    bad += 1;
                    None
                }
            },
        };
        let book = &mut self.books_mut()[id as usize];
        let mut ok = bad == 0 && book.begin_snapshot(tick_units);
        for (side, levels) in [(Side::Bid, bids), (Side::Ask, asks)] {
            for l in levels {
                match (parse_price(l.price), parse_size(l.size)) {
                    (Some(p), Some(s)) => {
                        if book.snapshot_level(side, p, s) != Outcome::Applied {
                            ok = false;
                        }
                    }
                    _ => {
                        bad += 1;
                        ok = false;
                    }
                }
            }
        }
        book.finish_snapshot(ok);
        self.counters.bad_values += bad;
    }

    fn apply_wire_change(&mut self, c: &WChange<'_>) {
        let Some(id) = self.id_of(c.asset_id) else {
            self.counters.unknown_asset += 1;
            return;
        };
        match (side_of(c.side), parse_price(c.price), parse_size(c.size)) {
            (Some(side), Some(p), Some(s)) => {
                self.apply_change(id, side, p, s);
            }
            _ => self.counters.bad_values += 1,
        }
    }
}
