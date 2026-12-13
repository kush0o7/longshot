//! The belt between the network task and the book owner.
//! The rule under test: a frame lost upstream must never leave a stale level.

use longshot_book::pipeline::{channel, Config, Ctl};
use longshot_book::BookSet;
use std::time::Instant;

const A: &str = "11111111111111111111111111111111111111111111111111111111111111111111111111111";
const B: &str = "22222222222222222222222222222222222222222222222222222222222222222222222222222";

fn snap(asset: &str, bid: &str) -> Vec<u8> {
    format!(r#"{{"market":"0xm","asset_id":"{asset}","timestamp":"1","hash":"h","bids":[{{"price":"{bid}","size":"10"}}],"asks":[{{"price":"0.60","size":"5"}}],"event_type":"book","tick_size":"0.01"}}"#).into_bytes()
}
fn change(asset: &str, price: &str, size: &str) -> Vec<u8> {
    format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{asset}","price":"{price}","size":"{size}","side":"BUY","hash":"h","best_bid":"0.4","best_ask":"0.6"}}],"timestamp":"2","event_type":"price_change"}}"#).into_bytes()
}
fn subscribed() -> Ctl {
    Ctl::Subscribed(vec![A.to_string(), B.to_string()])
}
fn small(slots: usize) -> Config {
    Config { wait: longshot_book::pipeline::WaitMode::Spin, ring_slots: slots, notice_slots: 8, latency_capacity: 1000 }
}
fn run_owner(o: longshot_book::pipeline::Owner) -> longshot_book::pipeline::OwnerReport {
    o.run(BookSet::new(), |s, f| s.apply_frame_sonic(f))
}

#[test]
fn frames_through_the_belt_give_the_same_books_as_applying_them_directly() {
    let frames = vec![snap(A, "0.40"), snap(B, "0.30"), change(A, "0.41", "7"), change(B, "0.29", "3"), change(A, "0.40", "0")];
    let mut direct = BookSet::new();
    direct.intern(A, 100);
    direct.intern(B, 100);
    for f in &frames {
        direct.apply_frame_sonic(f);
    }
    let (mut feeder, owner) = channel(Config::default(), Instant::now());
    let h = std::thread::spawn(move || run_owner(owner));
    assert!(feeder.send_ctl(subscribed()));
    for f in &frames {
        let t = feeder.now_ns();
        assert!(feeder.offer_frame(t, f));
    }
    assert_eq!(feeder.stats.dropped, 0);
    drop(feeder);
    let rep = h.join().unwrap();
    assert_eq!(rep.frames_processed, 5);
    assert_eq!(rep.latencies_ns.len(), 5);
    for asset in [A, B] {
        let (d, p) = (direct.book(direct.id_of(asset).unwrap()), rep.set.book(rep.set.id_of(asset).unwrap()));
        assert_eq!((d.best_bid(), d.best_ask(), d.is_ready()), (p.best_bid(), p.best_ask(), p.is_ready()));
    }
}

#[test]
fn a_full_belt_drops_counts_and_darkens_only_the_books_that_were_named() {
    let (mut feeder, owner) = channel(small(4), Instant::now());
    assert!(feeder.send_ctl(subscribed()));
    assert!(feeder.offer_frame(0, &snap(A, "0.40")));
    assert!(feeder.offer_frame(0, &snap(B, "0.30")));
    assert!(feeder.offer_frame(0, &change(A, "0.41", "7"))); // belt now full (4 items incl. ctl)
    assert!(!feeder.offer_frame(0, &change(A, "0.42", "9")));
    assert!(!feeder.offer_frame(0, &change(A, "0.43", "9")));
    assert_eq!(feeder.stats.dropped, 2);
    drop(feeder);
    let rep = run_owner(owner);
    let (a, b) = (rep.set.id_of(A).unwrap(), rep.set.id_of(B).unwrap());
    assert!(!rep.set.book(a).is_ready(), "A lost updates: must be dark, not stale");
    assert!(rep.set.book(a).best_bid().is_none(), "dark means empty, never stale levels");
    assert!(rep.set.book(b).is_ready(), "B was untouched by the drops");
    assert_eq!(rep.set.book(b).best_bid().unwrap().price, 3000);
    assert!(rep.notices_asset >= 1);
}

#[test]
fn a_dark_book_comes_back_only_with_a_fresh_snapshot() {
    let (mut feeder, owner) = channel(small(4), Instant::now());
    assert!(feeder.send_ctl(subscribed()));
    assert!(feeder.offer_frame(0, &snap(A, "0.40")));
    assert!(feeder.offer_frame(0, &change(A, "0.41", "7")));
    assert!(feeder.offer_frame(0, &change(A, "0.42", "7")));
    assert!(!feeder.offer_frame(0, &change(A, "0.43", "7"))); // lost
    let h = std::thread::spawn(move || run_owner(owner));
    // Wait for room first, so these two frames are genuinely accepted (a refused frame is a drop,
    // and a drop would - correctly - darken the book again).
    while !feeder.has_room() {
        std::thread::yield_now();
    }
    assert!(feeder.offer_frame(0, &snap(A, "0.50")));
    while !feeder.has_room() {
        std::thread::yield_now();
    }
    assert!(feeder.offer_frame(0, &change(A, "0.51", "1")));
    drop(feeder);
    let rep = h.join().unwrap();
    let book = rep.set.book(rep.set.id_of(A).unwrap());
    // After the lost frame, the fresh snapshot (0.50) plus the later update (0.51) were applied.
    assert!(book.is_ready());
    assert_eq!(book.best_bid().unwrap().price, 5100);
}

#[test]
fn a_dropped_frame_with_no_readable_asset_darkens_everything() {
    let (mut feeder, owner) = channel(small(3), Instant::now());
    assert!(feeder.send_ctl(subscribed()));
    assert!(feeder.offer_frame(0, &snap(A, "0.40")));
    assert!(feeder.offer_frame(0, &snap(B, "0.30")));
    assert!(!feeder.offer_frame(0, b"{not json at all"));
    assert_eq!(feeder.stats.notices_all, 1);
    drop(feeder);
    let rep = run_owner(owner);
    assert_eq!(rep.set.ready_count(), 0, "unknown damage: everything goes dark");
    assert_eq!(rep.notices_all, 1);
}

#[test]
fn a_dropped_frame_naming_too_many_books_darkens_everything() {
    let many: String = (0..20).map(|i| format!(r#"{{"asset_id":"{i}","event_type":"book"}}"#)).collect::<Vec<_>>().join(",");
    let frame = format!("[{many}]").into_bytes();
    let (mut feeder, owner) = channel(small(2), Instant::now());
    assert!(feeder.send_ctl(subscribed()));
    assert!(feeder.offer_frame(0, &snap(A, "0.40")));
    assert!(!feeder.offer_frame(0, &frame));
    drop(feeder);
    let rep = run_owner(owner);
    assert_eq!(rep.set.ready_count(), 0);
}

#[test]
fn if_the_notice_lane_is_full_later_frames_are_held_back_until_it_can_be_told() {
    let ids: Vec<String> = (0..3).map(|i| format!("{:0>77}", i + 1)).collect();
    let (mut feeder, owner) = channel(Config { wait: longshot_book::pipeline::WaitMode::Spin, ring_slots: 2, notice_slots: 2, latency_capacity: 10 }, Instant::now());
    assert!(feeder.send_ctl(Ctl::Subscribed(ids.clone())));
    assert!(feeder.offer_frame(0, &snap(&ids[0], "0.40")));
    for id in &ids {
        assert!(!feeder.offer_frame(0, &change(id, "0.41", "1")));
    }
    assert_eq!(feeder.stats.dropped, 3);
    // The lane is still full, so even this harmless frame must be refused rather than overtake the debt.
    assert!(!feeder.offer_frame(0, &change(&ids[0], "0.42", "1")));
    drop(feeder);
    let rep = run_owner(owner);
    assert_eq!(rep.set.ready_count(), 0, "nothing may look ready after unannounced damage");
}

#[test]
fn a_disconnect_wipes_the_books() {
    let (mut feeder, owner) = channel(Config::default(), Instant::now());
    assert!(feeder.send_ctl(subscribed()));
    assert!(feeder.offer_frame(0, &snap(A, "0.40")));
    assert!(feeder.send_ctl(Ctl::Down));
    drop(feeder);
    let rep = run_owner(owner);
    assert_eq!(rep.set.ready_count(), 0);
}

#[test]
fn a_busy_owner_and_a_tiny_notice_lane_never_deadlock() {
    // Regression: the notice lane filled while the belt was empty; the owner only read
    // notices when it had a frame, so the feeder waited for a notice nobody read.
    let ids: Vec<String> = (0..50).map(|i| format!("{:0>77}", i + 1)).collect();
    let (mut feeder, owner) = channel(Config { wait: longshot_book::pipeline::WaitMode::Spin, ring_slots: 2, notice_slots: 2, latency_capacity: 100_000 }, Instant::now());
    let h = std::thread::spawn(move || run_owner(owner));
    assert!(feeder.send_ctl(Ctl::Subscribed(ids.clone())));
    let deadline = Instant::now() + std::time::Duration::from_secs(20);
    let (mut accepted, mut offered) = (0u64, 0u64);
    while accepted < 2000 {
        assert!(Instant::now() < deadline, "feeder stuck: accepted {accepted} of {offered} offers");
        let id = &ids[(offered % 50) as usize];
        offered += 1;
        if feeder.offer_frame(0, &snap(id, "0.40")) {
            accepted += 1;
        }
    }
    let dropped = feeder.stats.dropped;
    drop(feeder);
    let rep = h.join().unwrap();
    assert_eq!(rep.frames_processed, accepted);
    assert_eq!(offered, accepted + dropped, "every offer is either processed or counted as dropped");
}

fn hybrid(slots: usize, notices: usize) -> Config {
    Config { wait: longshot_book::pipeline::WaitMode::Hybrid { spin_ns: 0 }, ring_slots: slots, notice_slots: notices, latency_capacity: 100_000 }
}

#[test]
fn a_sleeping_owner_wakes_for_every_frame_and_for_shutdown() {
    // spin_ns = 0: the owner goes to sleep the moment the belt is empty.
    let (mut feeder, owner) = channel(hybrid(64, 8), Instant::now());
    let h = std::thread::spawn(move || run_owner(owner));
    assert!(feeder.send_ctl(subscribed()));
    for i in 0..200u32 {
        let price = format!("0.{:02}", 10 + i % 40);
        let t = feeder.now_ns();
        assert!(feeder.offer_frame(t, &snap(A, &price)));
        if i % 20 == 0 {
            std::thread::sleep(std::time::Duration::from_millis(3)); // let the owner fall asleep
        }
    }
    drop(feeder); // must wake a sleeping owner so it can finish
    let started = Instant::now();
    let rep = h.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "owner did not wake for shutdown");
    assert_eq!(rep.frames_processed, 200);
}

#[test]
fn a_sleeping_owner_still_reads_notices_so_the_feeder_never_deadlocks() {
    let ids: Vec<String> = (0..50).map(|i| format!("{:0>77}", i + 1)).collect();
    let (mut feeder, owner) = channel(hybrid(2, 2), Instant::now());
    let h = std::thread::spawn(move || run_owner(owner));
    assert!(feeder.send_ctl(Ctl::Subscribed(ids.clone())));
    let deadline = Instant::now() + std::time::Duration::from_secs(20);
    let (mut accepted, mut offered) = (0u64, 0u64);
    while accepted < 2000 {
        assert!(Instant::now() < deadline, "feeder stuck: accepted {accepted} of {offered}");
        let id = &ids[(offered % 50) as usize];
        offered += 1;
        if feeder.offer_frame(0, &snap(id, "0.40")) {
            accepted += 1;
        }
    }
    drop(feeder);
    let rep = h.join().unwrap();
    assert_eq!(rep.frames_processed, accepted);
}
