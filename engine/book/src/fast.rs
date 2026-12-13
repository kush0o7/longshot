//! Allocation-free frame reader (Level 3, step 3.5).
//!
//! Plain words: the old reader built a fresh little list for every frame (a
//! list of messages, a list of levels...). Asking the system for memory that
//! often costs time and makes timing jumpy. This reader instead keeps ONE set of
//! reusable notepads. For each frame it jots down WHERE in the raw bytes each
//! price/size/asset id sits (a "span": start + length), then the book code
//! reads those spans straight out of the original bytes. Notepads are cleared,
//! never freed, so after warm-up there is nothing left to allocate.
//!
//! Safety valve: this reader only accepts frames it understands completely
//! (plain strings, no escapes, no duplicate keys, no surprises). Anything else
//! is handed to the reference parser, unchanged, and counted as a fallback. So
//! whatever this reader accepts means exactly what the reference would have
//! said, by construction, and exotic input behaves exactly as before.

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Span {
    off: u32,
    len: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LevelSpan {
    pub price: Span,
    pub size: Span,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ChangeSpan {
    pub asset: Span,
    pub price: Span,
    pub size: Span,
    pub side: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Event {
    #[default]
    Other,
    Book,
    PriceChange,
    TickSizeChange,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ObjRec {
    pub event: Event,
    pub asset: Option<Span>,
    pub tick: Option<Span>,
    pub new_tick: Option<Span>,
    /// `[start, end)` into `Scratch::levels`; empty if absent or null.
    pub bids: (u32, u32),
    pub asks: (u32, u32),
    /// `None` if `price_changes` was absent or null.
    pub changes: Option<(u32, u32)>,
}

/// The reusable notepads.
#[derive(Default)]
pub struct Scratch {
    pub(crate) levels: Vec<LevelSpan>,
    pub(crate) changes: Vec<ChangeSpan>,
    pub(crate) objs: Vec<ObjRec>,
}

impl Scratch {
    fn clear(&mut self) {
        self.levels.clear();
        self.changes.clear();
        self.objs.clear();
    }
}

impl Span {
    pub(crate) fn new(off: usize, len: usize) -> Option<Span> {
        Some(Span { off: u32::try_from(off).ok()?, len: u32::try_from(len).ok()? })
    }
    pub(crate) fn start(&self) -> usize {
        self.off as usize
    }
    pub(crate) fn len(&self) -> usize {
        self.len as usize
    }
    pub(crate) fn get<'t>(&self, text: &'t str) -> &'t str {
        &text[self.off as usize..(self.off + self.len) as usize]
    }
}

type R<T, E> = Result<T, E>;

struct SpanV(usize);
impl<'de> Visitor<'de> for SpanV {
    type Value = Span;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain string")
    }
    // Only the BORROWED form is accepted: an escaped string is a copy, which we refuse (fallback).
    fn visit_borrowed_str<E: de::Error>(self, s: &'de str) -> R<Span, E> {
        let off = (s.as_ptr() as usize).checked_sub(self.0).ok_or_else(|| E::custom("span before frame"))?;
        match (u32::try_from(off), u32::try_from(s.len())) {
            (Ok(off), Ok(len)) => Ok(Span { off, len }),
            _ => Err(E::custom("frame too large")),
        }
    }
}

struct SpanSeed(usize);
impl<'de> DeserializeSeed<'de> for SpanSeed {
    type Value = Span;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Span, D::Error> {
        d.deserialize_str(SpanV(self.0))
    }
}

struct OptSpanV(usize);
impl<'de> Visitor<'de> for OptSpanV {
    type Value = Option<Span>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain string or null")
    }
    fn visit_none<E: de::Error>(self) -> R<Option<Span>, E> {
        Ok(None)
    }
    fn visit_unit<E: de::Error>(self) -> R<Option<Span>, E> {
        Ok(None)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> R<Option<Span>, D::Error> {
        SpanSeed(self.0).deserialize(d).map(Some)
    }
}
struct OptSpanSeed(usize);
impl<'de> DeserializeSeed<'de> for OptSpanSeed {
    type Value = Option<Span>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Option<Span>, D::Error> {
        d.deserialize_option(OptSpanV(self.0))
    }
}

struct EventV;
impl<'de> Visitor<'de> for EventV {
    type Value = Event;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("event_type string or null")
    }
    fn visit_none<E: de::Error>(self) -> R<Event, E> {
        Ok(Event::Other)
    }
    fn visit_unit<E: de::Error>(self) -> R<Event, E> {
        Ok(Event::Other)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> R<Event, D::Error> {
        d.deserialize_str(EventStrV)
    }
}
struct EventStrV;
impl<'de> Visitor<'de> for EventStrV {
    type Value = Event;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a plain string")
    }
    fn visit_borrowed_str<E: de::Error>(self, s: &'de str) -> R<Event, E> {
        Ok(match s {
            "book" => Event::Book,
            "price_change" => Event::PriceChange,
            "tick_size_change" => Event::TickSizeChange,
            _ => Event::Other,
        })
    }
}
struct EventSeed;
impl<'de> DeserializeSeed<'de> for EventSeed {
    type Value = Event;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Event, D::Error> {
        d.deserialize_option(EventV)
    }
}

/// Which field a key names. Unknown keys are skipped, like the reference.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    EventType,
    AssetId,
    TickSize,
    NewTickSize,
    Bids,
    Asks,
    PriceChanges,
    Price,
    Size,
    Side,
    BestBid,
    BestAsk,
    Unknown,
}
struct KeyV;
impl<'de> Visitor<'de> for KeyV {
    type Value = Key;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a key")
    }
    fn visit_str<E: de::Error>(self, s: &str) -> R<Key, E> {
        Ok(match s {
            "event_type" => Key::EventType,
            "asset_id" => Key::AssetId,
            "tick_size" => Key::TickSize,
            "new_tick_size" => Key::NewTickSize,
            "bids" => Key::Bids,
            "asks" => Key::Asks,
            "price_changes" => Key::PriceChanges,
            "price" => Key::Price,
            "size" => Key::Size,
            "side" => Key::Side,
            "best_bid" => Key::BestBid,
            "best_ask" => Key::BestAsk,
            _ => Key::Unknown,
        })
    }
}
struct KeySeed;
impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Key;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Key, D::Error> {
        d.deserialize_identifier(KeyV)
    }
}

fn dup<E: de::Error>(seen: &mut u16, bit: u16) -> R<(), E> {
    if *seen & bit != 0 {
        return Err(E::custom("duplicate key"));
    }
    *seen |= bit;
    Ok(())
}

// ---- one level: {"price": "...", "size": "..."} ----
struct LevelSeed(usize);
struct LevelV(usize);
impl<'de> Visitor<'de> for LevelV {
    type Value = LevelSpan;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a level object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> R<LevelSpan, A::Error> {
        let (mut price, mut size, mut seen) = (None, None, 0u16);
        while let Some(k) = m.next_key_seed(KeySeed)? {
            match k {
                Key::Price => {
                    dup(&mut seen, 1)?;
                    price = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                Key::Size => {
                    dup(&mut seen, 2)?;
                    size = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                _ => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        match (price, size) {
            (Some(price), Some(size)) => Ok(LevelSpan { price, size }),
            _ => Err(de::Error::custom("level missing price or size")),
        }
    }
}
impl<'de> DeserializeSeed<'de> for LevelSeed {
    type Value = LevelSpan;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<LevelSpan, D::Error> {
        d.deserialize_map(LevelV(self.0))
    }
}

// ---- a list of levels (or null) ----
struct LevelsSeed<'s>(usize, &'s mut Vec<LevelSpan>);
struct LevelsOptV<'s>(usize, &'s mut Vec<LevelSpan>);
struct LevelsSeqV<'s>(usize, &'s mut Vec<LevelSpan>);
impl<'de> Visitor<'de> for LevelsSeqV<'_> {
    type Value = (u32, u32);
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of levels")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> R<(u32, u32), A::Error> {
        let start = u32::try_from(self.1.len()).map_err(|_| de::Error::custom("too many levels"))?;
        while let Some(l) = s.next_element_seed(LevelSeed(self.0))? {
            self.1.push(l);
        }
        let end = u32::try_from(self.1.len()).map_err(|_| de::Error::custom("too many levels"))?;
        Ok((start, end))
    }
}
impl<'de> Visitor<'de> for LevelsOptV<'_> {
    type Value = Option<(u32, u32)>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of levels or null")
    }
    fn visit_none<E: de::Error>(self) -> R<Option<(u32, u32)>, E> {
        Ok(None)
    }
    fn visit_unit<E: de::Error>(self) -> R<Option<(u32, u32)>, E> {
        Ok(None)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> R<Option<(u32, u32)>, D::Error> {
        d.deserialize_seq(LevelsSeqV(self.0, self.1)).map(Some)
    }
}
impl<'de> DeserializeSeed<'de> for LevelsSeed<'_> {
    type Value = Option<(u32, u32)>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Option<(u32, u32)>, D::Error> {
        d.deserialize_option(LevelsOptV(self.0, self.1))
    }
}

// ---- one price change ----
struct ChangeSeed(usize);
struct ChangeV(usize);
impl<'de> Visitor<'de> for ChangeV {
    type Value = ChangeSpan;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a price_change entry")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> R<ChangeSpan, A::Error> {
        let (mut asset, mut price, mut size, mut side, mut seen) = (None, None, None, None, 0u16);
        while let Some(k) = m.next_key_seed(KeySeed)? {
            match k {
                Key::AssetId => {
                    dup(&mut seen, 1)?;
                    asset = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                Key::Price => {
                    dup(&mut seen, 2)?;
                    price = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                Key::Size => {
                    dup(&mut seen, 4)?;
                    size = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                Key::Side => {
                    dup(&mut seen, 8)?;
                    side = Some(m.next_value_seed(SpanSeed(self.0))?);
                }
                // The reference checks these are string-or-null (and rejects duplicates); we do the same, then ignore them.
                Key::BestBid => {
                    dup(&mut seen, 16)?;
                    m.next_value_seed(OptSpanSeed(self.0))?;
                }
                Key::BestAsk => {
                    dup(&mut seen, 32)?;
                    m.next_value_seed(OptSpanSeed(self.0))?;
                }
                _ => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        match (asset, price, size, side) {
            (Some(asset), Some(price), Some(size), Some(side)) => Ok(ChangeSpan { asset, price, size, side }),
            _ => Err(de::Error::custom("price change missing a field")),
        }
    }
}
impl<'de> DeserializeSeed<'de> for ChangeSeed {
    type Value = ChangeSpan;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<ChangeSpan, D::Error> {
        d.deserialize_map(ChangeV(self.0))
    }
}
struct ChangesSeed<'s>(usize, &'s mut Vec<ChangeSpan>);
struct ChangesOptV<'s>(usize, &'s mut Vec<ChangeSpan>);
struct ChangesSeqV<'s>(usize, &'s mut Vec<ChangeSpan>);
impl<'de> Visitor<'de> for ChangesSeqV<'_> {
    type Value = (u32, u32);
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of changes")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> R<(u32, u32), A::Error> {
        let start = u32::try_from(self.1.len()).map_err(|_| de::Error::custom("too many changes"))?;
        while let Some(c) = s.next_element_seed(ChangeSeed(self.0))? {
            self.1.push(c);
        }
        let end = u32::try_from(self.1.len()).map_err(|_| de::Error::custom("too many changes"))?;
        Ok((start, end))
    }
}
impl<'de> Visitor<'de> for ChangesOptV<'_> {
    type Value = Option<(u32, u32)>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of changes or null")
    }
    fn visit_none<E: de::Error>(self) -> R<Option<(u32, u32)>, E> {
        Ok(None)
    }
    fn visit_unit<E: de::Error>(self) -> R<Option<(u32, u32)>, E> {
        Ok(None)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> R<Option<(u32, u32)>, D::Error> {
        d.deserialize_seq(ChangesSeqV(self.0, self.1)).map(Some)
    }
}
impl<'de> DeserializeSeed<'de> for ChangesSeed<'_> {
    type Value = Option<(u32, u32)>;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<Option<(u32, u32)>, D::Error> {
        d.deserialize_option(ChangesOptV(self.0, self.1))
    }
}

// ---- one message object ----
struct ObjSeed<'s>(usize, &'s mut Scratch);
struct ObjV<'s>(usize, &'s mut Scratch);
impl<'de> Visitor<'de> for ObjV<'_> {
    type Value = ObjRec;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a message object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> R<ObjRec, A::Error> {
        let mut rec = ObjRec::default();
        let mut seen = 0u16;
        while let Some(k) = m.next_key_seed(KeySeed)? {
            match k {
                Key::EventType => {
                    dup(&mut seen, 1)?;
                    rec.event = m.next_value_seed(EventSeed)?;
                }
                Key::AssetId => {
                    dup(&mut seen, 2)?;
                    rec.asset = m.next_value_seed(OptSpanSeed(self.0))?;
                }
                Key::TickSize => {
                    dup(&mut seen, 4)?;
                    rec.tick = m.next_value_seed(OptSpanSeed(self.0))?;
                }
                Key::NewTickSize => {
                    dup(&mut seen, 8)?;
                    rec.new_tick = m.next_value_seed(OptSpanSeed(self.0))?;
                }
                Key::Bids => {
                    dup(&mut seen, 16)?;
                    rec.bids = m.next_value_seed(LevelsSeed(self.0, &mut self.1.levels))?.unwrap_or((0, 0));
                }
                Key::Asks => {
                    dup(&mut seen, 32)?;
                    rec.asks = m.next_value_seed(LevelsSeed(self.0, &mut self.1.levels))?.unwrap_or((0, 0));
                }
                Key::PriceChanges => {
                    dup(&mut seen, 64)?;
                    rec.changes = m.next_value_seed(ChangesSeed(self.0, &mut self.1.changes))?;
                }
                _ => {
                    m.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(rec)
    }
}
impl<'de> DeserializeSeed<'de> for ObjSeed<'_> {
    type Value = ObjRec;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<ObjRec, D::Error> {
        d.deserialize_map(ObjV(self.0, self.1))
    }
}

// ---- the whole frame: one object, or an array of objects ----
struct FrameSeed<'s>(usize, &'s mut Scratch);
struct FrameV<'s>(usize, &'s mut Scratch);
impl<'de> Visitor<'de> for FrameV<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a message object or an array of them")
    }
    fn visit_map<A: MapAccess<'de>>(self, m: A) -> R<(), A::Error> {
        let rec = ObjV(self.0, &mut *self.1).visit_map(m)?;
        self.1.objs.push(rec);
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> R<(), A::Error> {
        while let Some(rec) = s.next_element_seed(ObjSeed(self.0, &mut *self.1))? {
            self.1.objs.push(rec);
        }
        Ok(())
    }
}
impl<'de> DeserializeSeed<'de> for FrameSeed<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> R<(), D::Error> {
        d.deserialize_any(FrameV(self.0, self.1))
    }
}

/// How a frame was read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Via {
    Targeted,
    General,
}

/// Read one whole frame into the notepads. `Ok((text, via))`: `text` is the frame as `&str`
/// (spans index into it); `Err(())` means "not a shape we fully understand":
/// use the reference parser. With `targeted` on, the price_change stencil is tried first.
pub(crate) fn parse<'t>(payload: &'t [u8], sc: &mut Scratch, targeted: bool) -> Result<(&'t str, Via), ()> {
    sc.clear();
    let text = std::str::from_utf8(payload).map_err(|_| ())?;
    if targeted {
        if crate::targeted::parse(text, sc) {
            return Ok((text, Via::Targeted));
        }
        sc.clear();
    }
    let mut de = sonic_rs::Deserializer::from_str(text);
    FrameSeed(text.as_ptr() as usize, sc).deserialize(&mut de).map_err(|_| ())?;
    de.end().map_err(|_| ())?;
    Ok((text, Via::General))
}
