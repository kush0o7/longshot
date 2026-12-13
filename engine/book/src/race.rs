//! Level 3 setup: a fair parser race. Nothing here is optimized.
//!
//! Fairness rules (each one closes a way a benchmark can quietly lie):
//!  1. SAME JOB. Every contender turns raw bytes into `Vec<Msg>`, the exact
//!     type the book consumes. Not "parse to its own DOM".
//!  2. CORRECT FIRST. `check_against_reference` must pass on every frame of the
//!     corpus before any timing is reported. A fast parser that disagrees with
//!     the reference on one frame is disqualified, not ranked.
//!  3. SAME INPUT. The corpus is real captured frames (snapshot arrays and
//!     small price_change objects), not synthetic JSON.
//!  4. THE BUFFER QUESTION. Some parsers (simd-json) parse in place and destroy
//!     their input; they need a mutable buffer. In production we own the socket
//!     buffer, so `BufferMode::Owned` (fresh copy made UNTIMED) is realistic.
//!     `BufferMode::SharedReadOnly` charges the copy, but only to contenders
//!     that need it. Both are reported.
//!  5. NO ORDER BIAS. Passes interleave contenders (A B C A B C ...), so
//!     thermal throttling and background load hit everyone alike; the median
//!     pass is reported.
//!  6. DROP IS PART OF THE JOB. The returned `Vec<Msg>` is dropped inside the
//!     timed region, for everyone.

use crate::decode::{decode, is_array_frame, msgs_from_wires, Msg, Wire};
use std::hint::black_box;
use std::time::Instant;

pub trait FrameParser {
    fn name(&self) -> String;
    /// True if the parser destroys / needs to mutate its input (simd-json style).
    fn needs_mut_buffer(&self) -> bool {
        false
    }
    fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String>;
}

/// The reference: serde_json with borrowed strings, exactly what `decode` does today.
pub struct SerdeTyped;

impl FrameParser for SerdeTyped {
    fn name(&self) -> String {
        "serde_json (typed, borrowed) [reference]".into()
    }
    fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String> {
        let f: &'a [u8] = frame;
        decode(f).map_err(|e| e.to_string())
    }
}

/// simd-json: parses IN PLACE (destroys its input), so it needs a mutable buffer.
pub struct SimdJson;

impl FrameParser for SimdJson {
    fn name(&self) -> String {
        "simd-json 0.19 (typed, in place)".into()
    }
    fn needs_mut_buffer(&self) -> bool {
        true
    }
    fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String> {
        let arr = is_array_frame(frame);
        if arr {
            let w: Vec<Wire<'a>> = simd_json::serde::from_slice(frame).map_err(|e| e.to_string())?;
            Ok(msgs_from_wires(w))
        } else {
            let w: Wire<'a> = simd_json::serde::from_slice(frame).map_err(|e| e.to_string())?;
            Ok(vec![Msg::from(w)])
        }
    }
}

/// sonic-rs: reads the buffer without changing it.
pub struct SonicRs;

impl FrameParser for SonicRs {
    fn name(&self) -> String {
        "sonic-rs 0.5 (typed, borrowed)".into()
    }
    fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String> {
        let f: &'a [u8] = frame;
        crate::decode::decode_sonic(f).map_err(|e| e.to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Disqualified {
    pub contender: String,
    pub frame_index: usize,
    pub why: String,
}

/// Rule 2. Every frame must parse to exactly the reference's output.
pub fn check_against_reference(
    reference: &mut dyn FrameParser,
    contender: &mut dyn FrameParser,
    frames: &[Vec<u8>],
) -> Result<(), Disqualified> {
    for (i, f) in frames.iter().enumerate() {
        let (mut a, mut b) = (f.clone(), f.clone());
        let want = reference.parse(&mut a);
        let got = contender.parse(&mut b);
        let same = match (&want, &got) {
            (Ok(w), Ok(g)) => w == g,
            (Err(_), Err(_)) => true, // both reject the frame
            _ => false,
        };
        if !same {
            return Err(Disqualified {
                contender: contender.name(),
                frame_index: i,
                why: match (&want, &got) {
                    (Ok(_), Err(e)) => format!("contender failed where the reference succeeded: {e}"),
                    (Err(_), Ok(_)) => "contender accepted a frame the reference rejects".into(),
                    _ => "outputs differ".into(),
                },
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferMode {
    /// We own each frame's buffer: a fresh copy is made outside the timer.
    Owned,
    /// The frame is shared/read-only: parsers that need a mutable buffer pay for a copy inside the timer.
    SharedReadOnly,
}

#[derive(Debug, Clone, Default)]
pub struct Timing {
    pub name: String,
    pub passes: usize,
    /// Median over passes of total ns for the whole corpus.
    pub median_pass_ns: u128,
    pub bytes: usize,
    pub frames: usize,
    /// Per-frame ns of the median pass, sorted.
    pub per_frame_ns: Vec<u64>,
    /// Same numbers in corpus order (frame i = frames[i]), for splitting by message type.
    pub per_frame_in_order: Vec<u64>,
}

/// Percentile `q` of the given values (sorted in place).
pub fn percentile(v: &mut [u64], q: f64) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[((v.len() - 1) as f64 * q).round() as usize]
}

impl Timing {
    /// Percentile over only the frames where `pick(i)` is true.
    pub fn pct_where(&self, q: f64, pick: impl Fn(usize) -> bool) -> u64 {
        let mut v: Vec<u64> = self.per_frame_in_order.iter().enumerate().filter(|(i, _)| pick(*i)).map(|(_, n)| *n).collect();
        percentile(&mut v, q)
    }
    /// Bytes per second over only the frames where `pick(i)` is true (MB/s).
    pub fn mb_per_s_where(&self, frames: &[Vec<u8>], pick: impl Fn(usize) -> bool) -> f64 {
        let (mut ns, mut b) = (0u128, 0usize);
        for (i, t) in self.per_frame_in_order.iter().enumerate() {
            if pick(i) {
                ns += *t as u128;
                b += frames[i].len();
            }
        }
        b as f64 / (ns.max(1) as f64 / 1e9) / 1e6
    }
    pub fn mb_per_s(&self) -> f64 {
        self.bytes as f64 / (self.median_pass_ns as f64 / 1e9) / 1e6
    }
    pub fn ns_per_frame(&self) -> f64 {
        self.median_pass_ns as f64 / self.frames.max(1) as f64
    }
    pub fn pct(&self, q: f64) -> u64 {
        if self.per_frame_ns.is_empty() {
            return 0;
        }
        self.per_frame_ns[((self.per_frame_ns.len() - 1) as f64 * q).round() as usize]
    }
}

fn one_pass(p: &mut dyn FrameParser, frames: &[Vec<u8>], mode: BufferMode) -> (u128, Vec<u64>) {
    let mut per = Vec::with_capacity(frames.len());
    let mut total = 0u128;
    for f in frames {
        let mut buf = f.clone(); // untimed: a fresh, owned, mutable buffer
        let t = Instant::now();
        if mode == BufferMode::SharedReadOnly && p.needs_mut_buffer() {
            buf = black_box(f.clone()); // the copy this parser forces on a shared buffer
        }
        let r = p.parse(&mut buf);
        black_box(&r);
        drop(r);
        let ns = t.elapsed().as_nanos();
        total += ns;
        per.push(ns as u64);
    }
    (total, per)
}

/// Rule 5: interleaved passes, median pass reported. Call only after every
/// contender has passed `check_against_reference`.
pub fn race(contenders: &mut [Box<dyn FrameParser>], frames: &[Vec<u8>], passes: usize, mode: BufferMode) -> Vec<Timing> {
    let bytes: usize = frames.iter().map(Vec::len).sum();
    let mut runs: Vec<Vec<(u128, Vec<u64>)>> = (0..contenders.len()).map(|_| Vec::new()).collect();
    for c in contenders.iter_mut() {
        black_box(one_pass(c.as_mut(), frames, mode)); // warm-up, discarded
    }
    for _ in 0..passes {
        for (i, c) in contenders.iter_mut().enumerate() {
            runs[i].push(one_pass(c.as_mut(), frames, mode));
        }
    }
    contenders
        .iter()
        .zip(runs)
        .map(|(c, mut r)| {
            r.sort_by_key(|(t, _)| *t);
            let (median_pass_ns, per_in_order) = r.swap_remove(r.len() / 2);
            let mut per = per_in_order.clone();
            per.sort_unstable();
            Timing { name: c.name(), passes, median_pass_ns, bytes, frames: frames.len(), per_frame_ns: per, per_frame_in_order: per_in_order }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus() -> Vec<Vec<u8>> {
        [
            &br#"[{"event_type":"book","asset_id":"A","tick_size":"0.01","bids":[{"price":"0.4","size":"1"}],"asks":[]},{"event_type":"book","asset_id":"B","bids":[],"asks":[]}]"#[..],
            br#"{"event_type":"price_change","price_changes":[{"asset_id":"A","price":"0.41","size":"5","side":"BUY","best_bid":"0.41","best_ask":"0.6"}]}"#,
            br#"{"event_type":"last_trade_price","asset_id":"A","price":"0.5"}"#,
            b"PONG",
        ]
        .iter()
        .map(|f| f.to_vec())
        .collect()
    }

    /// A contender that is fast but wrong: it silently drops the last level of every book.
    struct DropsALevel;
    impl FrameParser for DropsALevel {
        fn name(&self) -> String {
            "drops-a-level".into()
        }
        fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String> {
            let mut v = SerdeTyped.parse(frame)?;
            for m in &mut v {
                if let Msg::Book { bids, .. } = m {
                    bids.pop();
                }
            }
            Ok(v)
        }
    }

    /// Parses in place (like simd-json): scribbles over its input, so it needs a mutable buffer.
    struct Scribbler;
    impl FrameParser for Scribbler {
        fn name(&self) -> String {
            "scribbler".into()
        }
        fn needs_mut_buffer(&self) -> bool {
            true
        }
        fn parse<'a>(&mut self, frame: &'a mut [u8]) -> Result<Vec<Msg<'a>>, String> {
            SerdeTyped.parse(frame)
        }
    }

    #[test]
    fn the_reference_agrees_with_itself_including_on_frames_it_rejects() {
        assert_eq!(check_against_reference(&mut SerdeTyped, &mut SerdeTyped, &corpus()), Ok(()));
    }

    #[test]
    fn a_fast_but_wrong_parser_is_disqualified_with_the_frame_that_proves_it() {
        let d = check_against_reference(&mut SerdeTyped, &mut DropsALevel, &corpus()).unwrap_err();
        assert_eq!((d.frame_index, d.contender.as_str(), d.why.as_str()), (0, "drops-a-level", "outputs differ"));
    }

    #[test]
    fn the_race_reports_every_contender_in_both_buffer_modes() {
        for mode in [BufferMode::Owned, BufferMode::SharedReadOnly] {
            let mut cs: Vec<Box<dyn FrameParser>> = vec![Box::new(SerdeTyped), Box::new(Scribbler)];
            let t = race(&mut cs, &corpus(), 3, mode);
            assert_eq!(t.len(), 2);
            assert!(t.iter().all(|x| x.frames == 4 && x.median_pass_ns > 0 && x.per_frame_ns.len() == 4));
            assert!(t[0].mb_per_s() > 0.0 && t[0].pct(0.5) <= t[0].pct(0.99));
        }
    }
}
