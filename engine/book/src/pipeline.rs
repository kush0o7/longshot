//! Network task -> bounded ring -> ONE book-owner thread. No locks.
//!
//! Plain-words picture: the network side drops each frame into a bounded
//! conveyor belt (`rtrb`, a single-producer single-consumer ring). One worker
//! thread owns every order book and takes frames off the belt. Nothing is ever
//! shared by two threads at once, so there is nothing to lock.
//!
//! Three rules keep the data honest:
//!  1. NEVER WAIT. If the belt is full, the frame is dropped and counted.
//!  2. A DROP DARKENS. A dropped update may have changed a level we now never
//!     see, which would leave a stale level in the book. So every book named in
//!     the dropped frame goes NOT READY until its next fresh snapshot. If we
//!     cannot tell which books were hit (no asset id found, too many, or the
//!     notice lane is itself full) we darken ALL books. Safe over clever.
//!  3. NO FRAME AFTER AN UNANNOUNCED DROP. The owner always learns about a drop
//!     before it sees any frame pushed after that drop (the notice is pushed
//!     first; the owner reads notices after popping each frame). If the notice
//!     cannot be sent, later frames are dropped too until it can.
//!
//! Buffers are recycled through a second ring so the steady state allocates
//! nothing for frame bytes.

use crate::set::BookSet;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::{fence, AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// Longest asset id we carry in a drop notice (venue ids are ~77 digits).
const ID_CAP: usize = 96;
/// More distinct books than this in one dropped frame -> just darken everything.
const MAX_NOTICE_IDS: usize = 8;
/// Every pooled buffer starts this big, so a normal frame (even a single-book snapshot, ~3 KB)
/// never makes a recycled buffer grow. Only an opening multi-book snapshot (hundreds of KB) does.
const BUF_CAP: usize = 16 * 1024;

pub enum Ctl {
    /// A new connection subscribed to these assets: all books go dark first.
    Subscribed(Vec<String>),
    /// The connection went down.
    Down,
}

enum Item {
    Frame { recv_ns: u64, buf: Vec<u8> },
    Ctl(Ctl),
}

#[derive(Clone, Copy)]
enum Notice {
    /// `after` = how many belt items (frames + control events) were pushed BEFORE the drop,
    /// so the owner applies the notice exactly at that point in the stream.
    Asset { after: u64, len: u8, id: [u8; ID_CAP] },
    All { after: u64 },
}

/// What the owner does when the belt is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitMode {
    /// Poll forever: lowest wake-up delay, one core at 100%.
    Spin,
    /// Poll for `spin_ns`, then sleep until the feeder wakes us (or 1 ms passes).
    Hybrid { spin_ns: u64 },
}

/// How the feeder wakes a sleeping owner.
struct Wake {
    parked: AtomicBool,
    owner: OnceLock<Thread>,
}

impl Wake {
    /// Called after every push. One relaxed-cost atomic load unless the owner is asleep.
    fn nudge(&self) {
        fence(Ordering::SeqCst);
        if self.parked.load(Ordering::SeqCst) {
            if let Some(t) = self.owner.get() {
                t.unpark();
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Owner idle behaviour.
    pub wait: WaitMode,
    /// Frames the belt can hold.
    pub ring_slots: usize,
    /// Drop-notice lane size.
    pub notice_slots: usize,
    /// Latency samples to keep (preallocated; extra samples are counted, not stored).
    pub latency_capacity: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { wait: WaitMode::Spin, ring_slots: 4096, notice_slots: 64, latency_capacity: 1 << 20 }
    }
}

/// Producer-side counters (the network side).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FeederStats {
    pub offered: u64,
    pub pushed: u64,
    /// Frames dropped because the belt was full (or held back after an unannounced drop).
    pub dropped: u64,
    /// Buffers allocated because the recycle lane was empty (should stop growing after warm-up).
    pub fresh_buffers: u64,
    pub notices_asset: u64,
    pub notices_all: u64,
}

pub struct Feeder {
    items: Producer<Item>,
    free: Consumer<Vec<u8>>,
    notices: Producer<Notice>,
    /// A drop happened that the owner has not been told about yet.
    owe_all_notice: Option<u64>,
    /// Items pushed onto the belt so far (frames + control events).
    items_pushed: u64,
    pub stats: FeederStats,
    origin: Instant,
    wake: Arc<Wake>,
}

impl Drop for Feeder {
    fn drop(&mut self) {
        // The owner may be asleep; it must notice that we are gone.
        if let Some(t) = self.wake.owner.get() {
            t.unpark();
        }
    }
}

pub struct Owner {
    items: Consumer<Item>,
    free: Producer<Vec<u8>>,
    notices: Consumer<Notice>,
    origin: Instant,
    latency_capacity: usize,
    wait: WaitMode,
    wake: Arc<Wake>,
}

/// What the owner thread hands back when the feeder is gone and the belt is empty.
pub struct OwnerReport {
    pub set: BookSet,
    pub frames_processed: u64,
    pub ctl_processed: u64,
    /// recv -> book-updated, ns, in arrival order (only the first `latency_capacity`).
    pub latencies_ns: Vec<u32>,
    pub latency_not_stored: u64,
    pub notices_asset: u64,
    pub notices_all: u64,
}

pub fn channel(cfg: Config, origin: Instant) -> (Feeder, Owner) {
    let (items_p, items_c) = RingBuffer::<Item>::new(cfg.ring_slots.max(2));
    // The recycle lane must hold every buffer that can exist at once.
    let (mut free_p, free_c) = RingBuffer::<Vec<u8>>::new(cfg.ring_slots.max(2) + 8);
    let (notices_p, notices_c) = RingBuffer::<Notice>::new(cfg.notice_slots.max(2));
    // Pre-fill a few buffers so the first frames do not allocate either.
    for _ in 0..cfg.ring_slots.min(256) {
        let _ = free_p.push(Vec::with_capacity(BUF_CAP));
    }
    let wake = Arc::new(Wake { parked: AtomicBool::new(false), owner: OnceLock::new() });
    (
        Feeder { wake: wake.clone(), items: items_p, free: free_c, notices: notices_p, owe_all_notice: None, items_pushed: 0, stats: FeederStats::default(), origin },
        Owner { items: items_c, free: free_p, notices: notices_c, origin, latency_capacity: cfg.latency_capacity, wait: cfg.wait, wake },
    )
}

fn now_ns(origin: Instant) -> u64 {
    u64::try_from(origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// Distinct `"asset_id":"..."` values in a raw frame. `None` means "cannot tell".
fn asset_ids(frame: &[u8]) -> Option<([[u8; ID_CAP]; MAX_NOTICE_IDS], [u8; MAX_NOTICE_IDS], usize)> {
    const KEY: &[u8] = b"\"asset_id\":\"";
    let mut ids = [[0u8; ID_CAP]; MAX_NOTICE_IDS];
    let mut lens = [0u8; MAX_NOTICE_IDS];
    let mut n = 0usize;
    let mut i = 0usize;
    while i + KEY.len() <= frame.len() {
        if &frame[i..i + KEY.len()] != KEY {
            i += 1;
            continue;
        }
        let start = i + KEY.len();
        let end = start + frame[start..].iter().position(|&b| b == b'"')?;
        let id = &frame[start..end];
        if id.is_empty() || id.len() > ID_CAP {
            return None;
        }
        let seen = (0..n).any(|k| &ids[k][..lens[k] as usize] == id);
        if !seen {
            if n == MAX_NOTICE_IDS {
                return None;
            }
            ids[n][..id.len()].copy_from_slice(id);
            lens[n] = id.len() as u8;
            n += 1;
        }
        i = end;
    }
    if n == 0 {
        None
    } else {
        Some((ids, lens, n))
    }
}

impl Feeder {
    pub fn is_abandoned(&self) -> bool {
        self.items.is_abandoned()
    }

    /// Try to tell the owner "everything may be stale". Returns true if nothing is owed any more.
    fn settle_debt(&mut self) -> bool {
        if let Some(after) = self.owe_all_notice {
            if self.notices.push(Notice::All { after }).is_ok() {
                self.stats.notices_all += 1;
                self.owe_all_notice = None;
            } else {
                return false;
            }
        }
        true
    }

    fn announce_drop(&mut self, frame: &[u8]) {
        self.stats.dropped += 1;
        match asset_ids(frame) {
            Some((ids, lens, n)) => {
                for k in 0..n {
                    let note = Notice::Asset { after: self.items_pushed, len: lens[k], id: ids[k] };
                    if self.notices.push(note).is_ok() {
                        self.stats.notices_asset += 1;
                    } else {
                        self.owe_all_notice = Some(self.items_pushed);
                        break;
                    }
                }
            }
            None => self.owe_all_notice = Some(self.items_pushed),
        }
        let _ = self.settle_debt();
        // A sleeping owner must hear about drops, or an unread notice could block us for good.
        self.wake.nudge();
    }

    /// Hand one frame to the owner. NEVER waits. Returns false if it was dropped.
    /// `recv_ns` is the moment the frame came off the socket (same origin as the owner's clock).
    pub fn offer_frame(&mut self, recv_ns: u64, bytes: &[u8]) -> bool {
        self.stats.offered += 1;
        if !self.settle_debt() || self.items.slots() == 0 {
            self.announce_drop(bytes);
            return false;
        }
        let mut buf = match self.free.pop() {
            Ok(mut v) => {
                v.clear();
                v
            }
            Err(_) => {
                self.stats.fresh_buffers += 1;
                Vec::with_capacity(bytes.len().max(BUF_CAP))
            }
        };
        buf.extend_from_slice(bytes); // allocates only if this frame is bigger than any seen by this buffer
        match self.items.push(Item::Frame { recv_ns, buf }) {
            Ok(()) => {
                self.stats.pushed += 1;
                self.items_pushed += 1;
                self.wake.nudge();
                true
            }
            Err(_) => {
                self.announce_drop(bytes);
                false
            }
        }
    }

    /// Control events (connect/disconnect) are rare and must not be lost, so
    /// this one may wait for room. Returns false only if the owner is gone.
    pub fn send_ctl(&mut self, ctl: Ctl) -> bool {
        while !self.settle_debt() {
            if self.items.is_abandoned() {
                return false;
            }
            std::thread::yield_now();
        }
        let mut item = Item::Ctl(ctl);
        loop {
            match self.items.push(item) {
                Ok(()) => {
                    self.items_pushed += 1;
                    self.wake.nudge();
                    return true;
                }
                Err(rtrb::PushError::Full(back)) => {
                    if self.items.is_abandoned() {
                        return false;
                    }
                    item = back;
                    std::thread::yield_now();
                }
            }
        }
    }

    /// True if an `offer_frame` right now would be accepted (belt has room, no unannounced drop owed).
    pub fn has_room(&mut self) -> bool {
        self.settle_debt() && self.items.slots() > 0
    }

    pub fn now_ns(&self) -> u64 {
        now_ns(self.origin)
    }
}

impl Owner {
    /// Apply every notice whose position in the stream has been reached
    /// (`processed` = items handled so far; `u64::MAX` = flush at shutdown).
    fn drain_notices(&mut self, set: &mut BookSet, rep: &mut OwnerReport, processed: u64) {
        while let Ok(n) = self.notices.peek() {
            let after = match *n {
                Notice::All { after } | Notice::Asset { after, .. } => after,
            };
            if after > processed {
                break;
            }
            let Ok(n) = self.notices.pop() else { break };
            match n {
                Notice::All { .. } => {
                    set.mark_all_not_ready();
                    rep.notices_all += 1;
                }
                Notice::Asset { len, id, .. } => {
                    rep.notices_asset += 1;
                    if let Ok(s) = std::str::from_utf8(&id[..len as usize]) {
                        set.darken_asset(s);
                    } else {
                        set.mark_all_not_ready();
                    }
                }
            }
        }
    }

    pub fn new_report(&self) -> OwnerReport {
        OwnerReport {
            set: BookSet::new(),
            frames_processed: 0,
            ctl_processed: 0,
            latencies_ns: Vec::with_capacity(self.latency_capacity),
            latency_not_stored: 0,
            notices_asset: 0,
            notices_all: 0,
        }
    }

    /// Handle at most one item. Returns false if the belt is empty right now.
    /// (`run` is this in a loop; tests drive it by hand to watch for allocations.)
    pub fn step<F: FnMut(&mut BookSet, &[u8])>(&mut self, set: &mut BookSet, apply: &mut F, rep: &mut OwnerReport) -> bool {
        match self.items.pop() {
            Ok(item) => {
                self.handle(item, set, apply, rep);
                true
            }
            Err(_) => {
                // Idle: still read any notice that is already due, otherwise a full notice
                // lane would hold the feeder back forever while we sit here waiting for frames.
                self.drain_notices(set, rep, rep.frames_processed + rep.ctl_processed);
                false
            }
        }
    }

    /// Run until the feeder is dropped and the belt is empty. `apply` is the
    /// parse-and-update step (e.g. `BookSet::apply_frame_sonic`).
    pub fn run<F: FnMut(&mut BookSet, &[u8])>(mut self, mut set: BookSet, mut apply: F) -> OwnerReport {
        let mut rep = self.new_report();
        let _ = self.wake.owner.set(std::thread::current());
        let mut idle_since: Option<Instant> = None;
        loop {
            if self.step(&mut set, &mut apply, &mut rep) {
                idle_since = None;
                continue;
            }
            if self.items.is_abandoned() {
                // One more look: an item may have landed just before the producer left.
                if self.step(&mut set, &mut apply, &mut rep) {
                    continue;
                }
                self.drain_notices(&mut set, &mut rep, u64::MAX);
                break;
            }
            match self.wait {
                WaitMode::Spin => std::hint::spin_loop(),
                WaitMode::Hybrid { spin_ns } => {
                    let since = *idle_since.get_or_insert_with(Instant::now);
                    if since.elapsed().as_nanos() < u128::from(spin_ns) {
                        std::hint::spin_loop();
                    } else {
                        // Announce sleep, then look once more: a push that raced with the
                        // announcement is caught here (or by the 1 ms timeout, at worst).
                        self.wake.parked.store(true, Ordering::SeqCst);
                        fence(Ordering::SeqCst);
                        if self.items.is_empty() && !self.items.is_abandoned() {
                            std::thread::park_timeout(Duration::from_millis(1));
                        }
                        self.wake.parked.store(false, Ordering::SeqCst);
                        idle_since = None;
                    }
                }
            }
        }
        rep.set = set;
        rep
    }

    fn handle<F: FnMut(&mut BookSet, &[u8])>(&mut self, item: Item, set: &mut BookSet, apply: &mut F, rep: &mut OwnerReport) {
        // Notices are read AFTER the pop, so any drop that preceded this frame is already visible.
        self.drain_notices(set, rep, rep.frames_processed + rep.ctl_processed);
        match item {
            Item::Frame { recv_ns, buf } => {
                apply(set, &buf);
                let lat = now_ns(self.origin).saturating_sub(recv_ns);
                if rep.latencies_ns.len() < self.latency_capacity {
                    rep.latencies_ns.push(u32::try_from(lat).unwrap_or(u32::MAX));
                } else {
                    rep.latency_not_stored += 1;
                }
                rep.frames_processed += 1;
                let _ = self.free.push(buf); // lane full -> buffer freed (never happens: lane >= belt)
            }
            Item::Ctl(Ctl::Subscribed(assets)) => {
                rep.ctl_processed += 1;
                set.mark_all_not_ready();
                for a in &assets {
                    set.intern(a, 100);
                }
            }
            Item::Ctl(Ctl::Down) => {
                rep.ctl_processed += 1;
                set.mark_all_not_ready();
            }
        }
    }
}
