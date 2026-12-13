//! Targeted `price_change` reader (Level 3, step 3.7).
//!
//! Plain words: 98.5% of the venue's traffic is one message shape, and it is
//! written in a rigid, compact way. The general reader is built to cope with
//! anything JSON can throw at it, and pays for that. This reader is a stencil
//! cut for exactly this one shape: it walks the bytes once, checks every byte
//! against the stencil, and jots down where the price, size, side and asset id
//! sit. If ANYTHING does not fit the stencil (a space, an escape, a null, a key
//! it does not know, a duplicate, non-ASCII text, an unexpected event type...)
//! it says "not mine" and the general reader takes over, so the answer never
//! depends on this reader being clever. Declines are counted.
//!
//! No unsafe, no allocation: it only pushes spans into the reusable notepads.

use crate::fast::{ChangeSpan, Event, ObjRec, Scratch, Span};

struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    #[inline]
    fn eat(&mut self, c: u8) -> Option<()> {
        if *self.b.get(self.i)? == c {
            self.i += 1;
            Some(())
        } else {
            None
        }
    }

    /// A plain string: `"` then bytes that are printable ASCII and not `"` or `\`, then `"`.
    /// Returns the span of the contents (without quotes). Scans 8 bytes at a time.
    #[inline]
    fn string(&mut self) -> Option<Span> {
        self.eat(b'"')?;
        let start = self.i;
        let b = self.b;
        let mut i = start;
        // Fast lane: 8 bytes per step while the whole word is boring (printable ASCII, no quote, no backslash).
        while let Some(w) = b.get(i..i + 8) {
            let x = u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
            const ONES: u64 = 0x0101_0101_0101_0101;
            const HIGH: u64 = 0x8080_8080_8080_8080;
            let high_bit = x & HIGH; // any byte >= 0x80 (non-ASCII)
            let control = x.wrapping_sub(ONES * 0x20) & !x & HIGH; // any byte < 0x20 (valid because no high bits are set when we use it)
            let q = (x ^ (ONES * 0x22)).wrapping_sub(ONES) & !(x ^ (ONES * 0x22)) & HIGH; // any byte == '"'
            let bs = (x ^ (ONES * 0x5c)).wrapping_sub(ONES) & !(x ^ (ONES * 0x5c)) & HIGH; // any byte == '\\'
            if high_bit | control | q | bs != 0 {
                break;
            }
            i += 8;
        }
        // Careful lane: exact byte rules (also decides the closing quote).
        loop {
            let c = *b.get(i)?;
            if c == b'"' {
                break;
            }
            if !(0x20..0x7f).contains(&c) || c == b'\\' {
                return None;
            }
            i += 1;
        }
        let span = Span::new(start, i - start)?;
        self.i = i + 1;
        Some(span)
    }

    /// Key with the closing quote and colon, compared in place.
    #[inline]
    fn key(&mut self) -> Option<&'a [u8]> {
        let s = self.string()?;
        self.eat(b':')?;
        Some(&self.b[s.start()..s.start() + s.len()])
    }
}

/// One entry of `price_changes`: `{"asset_id":..,"price":..,"size":..,"side":..,"hash":..,"best_bid":..,"best_ask":..}`
/// with keys in any order, each at most once.
fn change(c: &mut Cur<'_>) -> Option<ChangeSpan> {
    c.eat(b'{')?;
    let (mut asset, mut price, mut size, mut side) = (None, None, None, None);
    let mut seen = 0u8;
    loop {
        let k = c.key()?;
        let bit = match k {
            b"asset_id" => 1,
            b"price" => 2,
            b"size" => 4,
            b"side" => 8,
            b"hash" => 16,
            b"best_bid" => 32,
            b"best_ask" => 64,
            _ => return None,
        };
        if seen & bit != 0 {
            return None;
        }
        seen |= bit;
        let v = c.string()?;
        match bit {
            1 => asset = Some(v),
            2 => price = Some(v),
            4 => size = Some(v),
            8 => side = Some(v),
            _ => {} // hash, best_bid, best_ask: validated as plain strings, not needed
        }
        match *c.b.get(c.i)? {
            b',' => c.i += 1,
            b'}' => {
                c.i += 1;
                break;
            }
            _ => return None,
        }
    }
    Some(ChangeSpan { asset: asset?, price: price?, size: size?, side: side? })
}

/// Read a whole frame if (and only if) it is exactly the stencil. On `false`
/// the notepads may hold partial junk; the caller clears them before falling back.
pub(crate) fn parse(text: &str, sc: &mut Scratch) -> bool {
    let mut c = Cur { b: text.as_bytes(), i: 0 };
    let mut run = || -> Option<()> {
        c.eat(b'{')?;
        let (mut seen_event, mut seen_market, mut seen_ts) = (false, false, false);
        let mut changes: Option<(u32, u32)> = None;
        loop {
            match c.key()? {
                b"market" => {
                    if seen_market {
                        return None;
                    }
                    seen_market = true;
                    c.string()?;
                }
                b"timestamp" => {
                    if seen_ts {
                        return None;
                    }
                    seen_ts = true;
                    c.string()?;
                }
                b"event_type" => {
                    if seen_event {
                        return None;
                    }
                    seen_event = true;
                    let s = c.string()?;
                    if &c.b[s.start()..s.start() + s.len()] != b"price_change" {
                        return None;
                    }
                }
                b"price_changes" => {
                    if changes.is_some() {
                        return None;
                    }
                    c.eat(b'[')?;
                    let start = u32::try_from(sc.changes.len()).ok()?;
                    if *c.b.get(c.i)? == b']' {
                        c.i += 1;
                    } else {
                        loop {
                            let ch = change(&mut c)?;
                            sc.changes.push(ch);
                            match *c.b.get(c.i)? {
                                b',' => c.i += 1,
                                b']' => {
                                    c.i += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                    changes = Some((start, u32::try_from(sc.changes.len()).ok()?));
                }
                _ => return None,
            }
            match *c.b.get(c.i)? {
                b',' => c.i += 1,
                b'}' => {
                    c.i += 1;
                    break;
                }
                _ => return None,
            }
        }
        if c.i != c.b.len() || !seen_event {
            return None;
        }
        sc.objs.push(ObjRec { event: Event::PriceChange, changes: Some(changes?), ..ObjRec::default() });
        Some(())
    };
    run().is_some()
}
