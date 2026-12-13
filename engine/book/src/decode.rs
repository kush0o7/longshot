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

/// The wire shape of one venue message. Public so alternative parsers (the race) can fill it.
#[derive(Debug, Deserialize)]
pub struct Wire<'a> {
    #[serde(borrow, default)]
    pub event_type: Option<&'a str>,
    #[serde(borrow, default)]
    pub asset_id: Option<&'a str>,
    #[serde(borrow, default)]
    pub tick_size: Option<&'a str>,
    #[serde(borrow, default)]
    pub new_tick_size: Option<&'a str>,
    #[serde(borrow, default)]
    pub bids: Option<Vec<WLevel<'a>>>,
    #[serde(borrow, default)]
    pub asks: Option<Vec<WLevel<'a>>>,
    #[serde(borrow, default)]
    pub price_changes: Option<Vec<WChange<'a>>>,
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

/// True if the frame is a JSON array (the opening snapshot) rather than one object.
pub fn is_array_frame(payload: &[u8]) -> bool {
    payload.iter().find(|b| !b.is_ascii_whitespace()).copied() == Some(b'[')
}

/// Turn parsed wire objects into typed messages (shared by every parser).
pub fn msgs_from_wires<'a>(wires: Vec<Wire<'a>>) -> Vec<Msg<'a>> {
    wires.into_iter().map(Msg::from).collect()
}

/// Decode one frame (object or array of objects).
pub fn decode(payload: &[u8]) -> Result<Vec<Msg<'_>>, serde_json::Error> {
    if is_array_frame(payload) {
        let wires: Vec<Wire<'_>> = serde_json::from_slice(payload)?;
        Ok(msgs_from_wires(wires))
    } else {
        let w: Wire<'_> = serde_json::from_slice(payload)?;
        Ok(vec![Msg::from(w)])
    }
}

/// Same as [`decode`] but with sonic-rs (the parser-race winner). Must stay
/// output-identical to `decode`; the race oracle and a test enforce it.
pub fn decode_sonic(payload: &[u8]) -> Result<Vec<Msg<'_>>, sonic_rs::Error> {
    if is_array_frame(payload) {
        let wires: Vec<Wire<'_>> = sonic_rs::from_slice(payload)?;
        Ok(msgs_from_wires(wires))
    } else {
        let w: Wire<'_> = sonic_rs::from_slice(payload)?;
        Ok(vec![Msg::from(w)])
    }
}

/// Lets two different iterator types sit in one array.
enum Either<A, B> {
    A(A),
    B(B),
}
impl<'x, A: Iterator<Item = (&'x str, &'x str)>, B: Iterator<Item = (&'x str, &'x str)>> Iterator for Either<A, B> {
    type Item = (&'x str, &'x str);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Either::A(a) => a.next(),
            Either::B(b) => b.next(),
        }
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

    /// The production path: allocation-free reader first; anything unusual goes to
    /// the reference parser (sonic-rs) and is counted in `fast_fallbacks`.
    pub fn apply_frame_fast(&mut self, payload: &[u8]) {
        self.counters.frames += 1;
        let mut sc = std::mem::take(&mut self.scratch); // moves three empty-or-warm Vecs; no allocation
        match crate::fast::parse(payload, &mut sc, self.targeted) {
            Ok((text, via)) => {
                if via == crate::fast::Via::Targeted {
                    self.counters.targeted_hits += 1;
                } else if self.targeted && sc.objs.iter().any(|o| o.event == crate::fast::Event::PriceChange) {
                    self.counters.targeted_declined += 1;
                }
                for o in &sc.objs {
                    match o.event {
                        crate::fast::Event::Book => match o.asset {
                            Some(a) => {
                                let lv = |r: (u32, u32)| sc.levels[r.0 as usize..r.1 as usize].iter().map(|l| (l.price.get(text), l.size.get(text)));
                                self.apply_snapshot(a.get(text), o.tick.map(|t| t.get(text)), lv(o.bids), lv(o.asks));
                            }
                            None => self.counters.parse_errors += 1,
                        },
                        crate::fast::Event::PriceChange => match o.changes {
                            Some((a, b)) => {
                                for c in &sc.changes[a as usize..b as usize] {
                                    self.apply_change_fields(c.asset.get(text), c.price.get(text), c.size.get(text), c.side.get(text));
                                }
                            }
                            None => self.counters.parse_errors += 1,
                        },
                        crate::fast::Event::TickSizeChange => match (o.asset, o.new_tick) {
                            (Some(a), Some(t)) => self.apply_tick_change(a.get(text), t.get(text)),
                            _ => self.counters.parse_errors += 1,
                        },
                        crate::fast::Event::Other => {}
                    }
                }
            }
            Err(()) => {
                self.counters.fast_fallbacks += 1;
                match decode_sonic(payload) {
                    Ok(msgs) => {
                        for m in &msgs {
                            self.apply_msg(m);
                        }
                    }
                    Err(_) => self.counters.parse_errors += 1,
                }
            }
        }
        self.scratch = sc;
    }

    /// `apply_frame` with the sonic-rs parser.
    pub fn apply_frame_sonic(&mut self, payload: &[u8]) {
        self.counters.frames += 1;
        match decode_sonic(payload) {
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
            Msg::Book { asset, tick, bids, asks } => self.apply_snapshot(asset, *tick, bids.iter().map(|l| (l.price, l.size)), asks.iter().map(|l| (l.price, l.size))),
            Msg::PriceChange { changes } => {
                for c in changes {
                    self.apply_wire_change(c);
                }
            }
            Msg::TickSizeChange { asset, new_tick } => self.apply_tick_change(asset, new_tick),
            Msg::Malformed(_) => self.counters.parse_errors += 1,
            Msg::Other => {}
        }
    }

    fn apply_tick_change(&mut self, asset: &str, new_tick: &str) {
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

    fn apply_snapshot<'x>(&mut self, asset: &str, tick: Option<&str>, bids: impl Iterator<Item = (&'x str, &'x str)>, asks: impl Iterator<Item = (&'x str, &'x str)>) {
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
        for (side, levels) in [(Side::Bid, Either::A(bids)), (Side::Ask, Either::B(asks))] {
            for (lp, ls) in levels {
                match (parse_price(lp), parse_size(ls)) {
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
        self.apply_change_fields(c.asset_id, c.price, c.size, c.side);
    }

    fn apply_change_fields(&mut self, asset_id: &str, price: &str, size: &str, side: &str) {
        let Some(id) = self.id_of(asset_id) else {
            self.counters.unknown_asset += 1;
            return;
        };
        match (side_of(side), parse_price(price), parse_size(size)) {
            (Some(side), Some(p), Some(s)) => {
                self.apply_change(id, side, p, s);
            }
            _ => {
                self.counters.bad_values += 1;
                // An update we cannot read may have changed this book: go dark until its next snapshot.
                self.book_mut(id).reject_bad_value();
            }
        }
    }
}
