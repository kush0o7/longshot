//! Replay a capture through the order books, exactly as a live consumer would.
//!
//! Rules mirrored from live operation:
//! * a `subscribed` control record (a new connection) wipes every book to
//!   "not ready", then registers that connection's assets;
//! * a `disconnect` / `connect_failed` also marks everything not ready (the
//!   data stopped; nothing we hold can be trusted any more);
//! * a book only becomes ready through its own fresh `book` snapshot.

use longshot_book::decode::{decode, Msg, WChange};
use longshot_book::BookSet;
use longshot_common::record::Kind;
use longshot_common::replay::{Capture, RunId};
use std::collections::HashMap;

/// Default grid until a snapshot declares the real tick (0.01).
const DEFAULT_TICK: u32 = 100;

/// Hooks for checks that need to see the book just before / after an update.
pub trait Observer {
    /// A venue snapshot is about to be applied; `set` still holds the previous state.
    fn before_snapshot(&mut self, _set: &BookSet, _msg: &Msg<'_>, _mono_ns: u64) {}
    /// A `price_change` message has just been applied in full.
    fn after_price_change(&mut self, _set: &BookSet, _changes: &[WChange<'_>], _mono_ns: u64) {}
}

pub struct NoObserver;
impl Observer for NoObserver {}

/// Where the books stood at the end of one run.
pub struct RunEnd {
    pub run: RunId,
    pub set: BookSet,
    pub last_seq: u64,
    pub last_wall_ns: u64,
    pub connection: u32,
}

pub fn replay(cap: &Capture, obs: &mut dyn Observer) -> Vec<RunEnd> {
    let mut order: Vec<RunId> = Vec::new();
    let mut sets: HashMap<RunId, RunEnd> = HashMap::new();
    for (run, rec) in &cap.records {
        let end = sets.entry(*run).or_insert_with(|| {
            order.push(*run);
            RunEnd { run: *run, set: BookSet::new(), last_seq: 0, last_wall_ns: 0, connection: 0 }
        });
        end.last_seq = rec.seq;
        end.last_wall_ns = rec.wall_ns;
        match rec.kind {
            Kind::Ctl => {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&rec.payload) else { continue };
                match v.get("event").and_then(|e| e.as_str()) {
                    Some("subscribed") => {
                        end.set.mark_all_not_ready();
                        end.connection = rec.conn_id;
                        for a in v.get("assets").and_then(|a| a.as_array()).into_iter().flatten().filter_map(|a| a.as_str()) {
                            end.set.intern(a, DEFAULT_TICK);
                        }
                    }
                    Some("disconnect" | "connect_failed") => end.set.mark_all_not_ready(),
                    _ => {}
                }
            }
            Kind::Pong => {}
            Kind::Msg => {
                end.set.counters.frames += 1;
                let msgs = match decode(&rec.payload) {
                    Ok(m) => m,
                    Err(_) => {
                        end.set.counters.parse_errors += 1;
                        continue;
                    }
                };
                for m in &msgs {
                    if matches!(m, Msg::Book { .. }) {
                        obs.before_snapshot(&end.set, m, rec.mono_ns);
                    }
                    end.set.apply_msg(m);
                    if let Msg::PriceChange { changes } = m {
                        obs.after_price_change(&end.set, changes, rec.mono_ns);
                    }
                }
            }
        }
    }
    order.into_iter().filter_map(|r| sets.remove(&r)).collect()
}
