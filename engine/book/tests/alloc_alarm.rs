//! ALLOCATION ALARM.
//!
//! Plain words: asking the operating system for memory mid-stream is slow and
//! unpredictable (it can take microseconds, and sometimes much more). So once
//! the system is warmed up, the hot path - frame arrives -> ring -> parse ->
//! book updated -> buffer recycled - must not ask for memory at all. This test
//! swaps in a global allocator that counts every request and FAILS if the
//! steady state makes even one.
//!
//! The pipeline is driven on ONE thread (feeder.offer, then owner.step) so the
//! counter sees exactly the hot path and nothing else.

use longshot_book::pipeline::{channel, Config, Ctl};
use longshot_book::BookSet;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Diagnostic: when set, the NEXT allocation prints where it came from.
static TRACE_NEXT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if TRACE_NEXT.swap(false, Relaxed) {
            let bt = std::backtrace::Backtrace::force_capture();
            eprintln!("ALLOC of {} bytes from:\n{bt}", l.size());
        }
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(n as u64, Relaxed);
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static A: Counting = Counting;

fn asset(i: usize) -> String {
    format!("{:0>77}", i + 1)
}

fn snapshot(a: &str) -> Vec<u8> {
    let bids: Vec<String> = (1..=30).map(|k| format!(r#"{{"price":"0.{:02}","size":"{}.5"}}"#, k, 100 + k)).collect();
    let asks: Vec<String> = (40..=90).rev().map(|k| format!(r#"{{"price":"0.{:02}","size":"{}"}}"#, k, 50 + k)).collect();
    format!(r#"{{"market":"0xabc","asset_id":"{a}","timestamp":"1","hash":"h","bids":[{}],"asks":[{}],"event_type":"book","tick_size":"0.01"}}"#, bids.join(","), asks.join(",")).into_bytes()
}

fn change(a: &str, price: u32, size: u32, side: &str) -> Vec<u8> {
    format!(r#"{{"market":"0xabc","price_changes":[{{"asset_id":"{a}","price":"0.{price:02}","size":"{size}","side":"{side}","hash":"h","best_bid":"0.30","best_ask":"0.40"}}],"timestamp":"2","event_type":"price_change"}}"#).into_bytes()
}

fn frames() -> Vec<Vec<u8>> {
    let ids: Vec<String> = (0..4).map(asset).collect();
    let mut v = Vec::new();
    for a in &ids {
        v.push(snapshot(a));
    }
    for i in 0..400u32 {
        let a = &ids[(i % 4) as usize];
        v.push(change(a, 10 + i % 25, (i * 7) % 90, if i % 2 == 0 { "BUY" } else { "SELL" }));
    }
    // a frame that is not for any book we know, and one that is not an update at all
    v.push(br#"{"market":"0xabc","asset_id":"999","price":"0.5","event_type":"last_trade_price"}"#.to_vec());
    v
}

#[test]
fn steady_state_hot_path_allocates_nothing() {
    let frames = frames();
    let ids: Vec<String> = (0..4).map(asset).collect();
    let (mut feeder, mut owner) = channel(Config { wait: longshot_book::pipeline::WaitMode::Spin, ring_slots: 1024, notice_slots: 8, latency_capacity: 100_000 }, Instant::now());
    let mut set = BookSet::new();
    let mut rep = owner.new_report();
    let mut apply = |s: &mut BookSet, f: &[u8]| s.apply_frame_fast(f);
    assert!(feeder.send_ctl(Ctl::Subscribed(ids)));
    assert!(owner.step(&mut set, &mut apply, &mut rep));

    // WARM-UP: first pass is allowed to allocate (buffers grow to size, scratch fills).
    for f in &frames {
        let t = feeder.now_ns();
        assert!(feeder.offer_frame(t, f));
        assert!(owner.step(&mut set, &mut apply, &mut rep));
    }
    assert_eq!(set.ready_count(), 4, "warm-up must leave the books live");

    // MEASURED: same traffic again, counting every memory request.
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    for _ in 0..5 {
        for f in &frames {
            let t = feeder.now_ns();
            assert!(feeder.offer_frame(t, f));
            assert!(owner.step(&mut set, &mut apply, &mut rep));
        }
    }
    let (allocs, bytes) = (ALLOCS.load(Relaxed) - a0, BYTES.load(Relaxed) - b0);
    let n = 5 * frames.len();
    assert_eq!(rep.frames_processed as usize, 6 * frames.len());
    assert_eq!(allocs, 0, "hot path asked for memory {allocs} times ({bytes} bytes) over {n} frames = {:.2} per frame", allocs as f64 / n as f64);
}

/// Diagnostic, not a gate: where do the allocations come from?
///   cargo test -p longshot-book --test alloc_alarm breakdown -- --ignored --nocapture
#[test]
#[ignore]
fn breakdown() {
    use longshot_book::decode::decode_sonic;
    fn count<R>(f: impl FnOnce() -> R) -> (u64, R) {
        let a0 = ALLOCS.load(Relaxed);
        let r = f();
        (ALLOCS.load(Relaxed) - a0, r)
    }
    let ids: Vec<String> = (0..4).map(asset).collect();
    let snap = snapshot(&ids[0]);
    let pc = change(&ids[0], 20, 5, "BUY");
    let mut set = BookSet::new();
    for i in &ids {
        set.intern(i, 100);
    }
    set.apply_frame_sonic(&snap); // warm
    for (name, frame) in [("price_change", &pc), ("book snapshot (30 bids, 51 asks)", &snap)] {
        let (parse, _) = count(|| decode_sonic(frame).map(|m| m.len()).unwrap_or(0));
        let (full, _) = count(|| set.apply_frame_sonic(frame));
        set.apply_frame_fast(frame); // warm the notepads
        let (fast, _) = count(|| set.apply_frame_fast(frame));
        println!("{name:<34} old reader: parse-only {parse}, parse+apply {full} allocs | allocation-free reader: {fast} allocs");
    }
    // the ring and buffer recycling on their own
    let (mut feeder, mut owner) = channel(Config { wait: longshot_book::pipeline::WaitMode::Spin, ring_slots: 64, notice_slots: 8, latency_capacity: 1000 }, Instant::now());
    let mut s2 = BookSet::new();
    let mut rep = owner.new_report();
    let mut noop = |_: &mut BookSet, _: &[u8]| {};
    for _ in 0..3 {
        feeder.offer_frame(0, &pc);
        owner.step(&mut s2, &mut noop, &mut rep);
    }
    let (ring, _) = count(|| {
        for _ in 0..100 {
            feeder.offer_frame(0, &pc);
            owner.step(&mut s2, &mut noop, &mut rep);
        }
    });
    println!("ring + buffer recycling alone: {ring} allocs over 100 frames");
}

#[test]
#[ignore]
fn where_does_the_snapshot_allocation_come_from() {
    let ids: Vec<String> = (0..4).map(asset).collect();
    let snap = snapshot(&ids[0]);
    let mut set = BookSet::new();
    for i in &ids {
        set.intern(i, 100);
    }
    set.apply_frame_fast(&snap);
    set.apply_frame_fast(&snap);
    TRACE_NEXT.store(true, Relaxed);
    set.apply_frame_fast(&snap);
    TRACE_NEXT.store(false, Relaxed);
}
