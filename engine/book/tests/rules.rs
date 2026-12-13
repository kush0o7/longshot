//! The safety rules of the book, one test each, plus the proof about the real
//! venue snapshot ("bids low->high, asks high->low").

use longshot_book::decode::{decode, Msg, WLevel};
use longshot_book::fixed::{parse_price, parse_size};
use longshot_book::{Book, BookSet, Outcome, Side};

const REAL_SNAPSHOT: &[u8] = include_bytes!("fixtures/real_snapshot_200.json");

fn book(tick: u32) -> Book {
    Book::new(tick).unwrap()
}

fn ready_book(tick: u32) -> Book {
    let mut b = book(tick);
    assert!(b.begin_snapshot(None));
    b.finish_snapshot(true);
    b
}

fn levels(b: &Book, s: Side) -> Vec<(u32, u64)> {
    b.levels(s).map(|l| (l.price, l.size)).collect()
}

// ---- proof about the real venue data ---------------------------------------

#[test]
fn real_snapshot_has_bids_ascending_and_asks_descending_so_best_is_last() {
    let msgs = decode(REAL_SNAPSHOT).unwrap();
    assert_eq!(msgs.len(), 200, "the real opening snapshot is one array of 200 books");
    let (mut with_bids, mut with_asks) = (0, 0);
    for m in &msgs {
        let Msg::Book { bids, asks, .. } = m else { panic!("expected only books") };
        let bp: Vec<u32> = bids.iter().map(|l| parse_price(l.price).unwrap()).collect();
        let ap: Vec<u32> = asks.iter().map(|l| parse_price(l.price).unwrap()).collect();
        assert!(bp.windows(2).all(|w| w[0] < w[1]), "bids must be strictly ascending");
        assert!(ap.windows(2).all(|w| w[0] > w[1]), "asks must be strictly descending");
        with_bids += usize::from(!bp.is_empty());
        with_asks += usize::from(!ap.is_empty());
    }
    assert!(with_bids > 150 && with_asks > 150, "{with_bids} {with_asks}: a meaningful sample");
}

fn build<'a>(msgs: &[Msg<'a>], mut reorder: impl FnMut(&mut Vec<WLevel<'a>>)) -> BookSet {
    let mut set = BookSet::new();
    for m in msgs {
        if let Msg::Book { asset, .. } = m {
            set.intern(asset, 100).unwrap();
        }
    }
    for m in msgs {
        let Msg::Book { asset, tick, bids, asks } = m else { unreachable!() };
        let (mut bids, mut asks) = (bids.clone(), asks.clone());
        reorder(&mut bids);
        reorder(&mut asks);
        set.apply_msg(&Msg::Book { asset, tick: *tick, bids, asks });
    }
    set
}

#[test]
fn the_book_does_not_depend_on_input_order_and_best_is_the_last_listed_level() {
    let msgs = decode(REAL_SNAPSHOT).unwrap();
    let as_given = build(&msgs, |_| {});
    let reversed = build(&msgs, |v| v.reverse());
    let mut rng = fastrand::Rng::with_seed(7);
    let shuffled = build(&msgs, |v| rng.shuffle(v));

    assert_eq!(as_given.ready_count(), 200, "all 200 real books accepted: {:?}", as_given.totals());
    assert_eq!(as_given.totals().rejected(), 0);
    for id in 0..200 {
        for other in [&reversed, &shuffled] {
            for side in [Side::Bid, Side::Ask] {
                assert_eq!(levels(as_given.book(id), side), levels(other.book(id), side), "book {id} {side:?}");
            }
        }
        as_given.book(id).check_invariants().unwrap();
    }
    // best price == the LAST level in the venue's list, on both sides
    for (id, m) in msgs.iter().enumerate() {
        let Msg::Book { bids, asks, .. } = m else { unreachable!() };
        let b = as_given.book(id as u32);
        assert_eq!(b.best_bid().map(|l| l.price), bids.last().map(|l| parse_price(l.price).unwrap()));
        assert_eq!(b.best_ask().map(|l| l.price), asks.last().map(|l| parse_price(l.price).unwrap()));
        assert_eq!(b.best_bid().map(|l| l.size), bids.last().map(|l| parse_size(l.size).unwrap()));
    }
}

#[test]
fn real_books_use_the_tick_their_snapshot_declares() {
    let msgs = decode(REAL_SNAPSHOT).unwrap();
    let set = build(&msgs, |_| {});
    let (mut t100, mut t10) = (0, 0);
    for id in 0..200 {
        match set.book(id).tick() {
            100 => t100 += 1,
            10 => t10 += 1,
            other => panic!("unexpected tick {other}"),
        }
    }
    assert_eq!(t100 + t10, 200);
    assert!(t100 > 0 && t10 > 0, "both 0.01 and 0.001 markets are present: {t100}/{t10}");
    assert_eq!(set.book(0).slots(), if set.book(0).tick() == 100 { 99 } else { 999 });
}

// ---- safety rules ------------------------------------------------------------

#[test]
fn off_grid_price_is_rejected_counted_and_never_rounded() {
    for bad in [855u32, 850, 1] {
        // a ready 0.01-tick book holding a real level
        let mut b = ready_book(100);
        b.apply_change(Side::Bid, 800, 5);
        assert_eq!(b.apply_change(Side::Bid, bad, 5), Outcome::RejectedOffGrid, "{bad}");
        assert_eq!(b.counters.rejected_off_grid, 1);
        // nothing was rounded onto a neighbouring level, and the level we DID hold
        // is gone too (the book is dark): it could be stale.
        assert_eq!(levels(&b, Side::Bid), vec![], "{bad}");
        assert!(!b.is_ready());
    }
}

#[test]
fn out_of_range_prices_are_rejected_and_counted() {
    for p in [0u32, 10_000, 10_010, 20_000, u32::MAX - (u32::MAX % 10)] {
        let mut b = ready_book(10);
        assert_eq!(b.apply_change(Side::Ask, p, 1), Outcome::RejectedOutOfRange, "{p}");
        assert_eq!(b.counters.rejected_out_of_range, 1, "{p}");
        assert!(!b.is_ready(), "{p}");
    }
    let mut b = ready_book(10);
    assert_eq!(b.apply_change(Side::Ask, 10, 1), Outcome::Applied); // 0.001 is the lowest legal
    assert_eq!(b.apply_change(Side::Ask, 9_990, 1), Outcome::Applied); // 0.999 the highest
    assert_eq!(b.level_count(Side::Ask), 2);
}

#[test]
fn a_rejected_update_darkens_the_book_until_its_next_fresh_snapshot() {
    let mut b = ready_book(100);
    b.apply_change(Side::Bid, 4_000, 10);
    b.apply_change(Side::Ask, 6_000, 10);
    assert!(b.is_ready() && b.best_bid().is_some());

    // The venue sends a price we cannot place on our grid.
    assert_eq!(b.apply_change(Side::Bid, 4_050, 7), Outcome::RejectedOffGrid);
    assert!(!b.is_ready(), "a possibly-stale book must not stay readable");
    assert_eq!((b.best_bid(), b.best_ask()), (None, None), "stale levels are gone, not hidden");
    assert_eq!((b.counters.rejected_off_grid, b.counters.went_dark), (1, 1));

    // Further updates are refused and counted, and do not bring it back.
    assert_eq!(b.apply_change(Side::Bid, 4_100, 1), Outcome::RejectedNotReady);
    assert_eq!(b.counters.rejected_not_ready, 1);
    assert_eq!(b.counters.went_dark, 1, "an already-dark book is not 'darkened' again");
    assert!(!b.is_ready());

    // Only a fresh snapshot restores it, with exactly the snapshot's contents.
    b.begin_snapshot(None);
    b.snapshot_level(Side::Bid, 3_900, 4);
    b.finish_snapshot(true);
    assert!(b.is_ready());
    assert_eq!(levels(&b, Side::Bid), vec![(3_900, 4)]);
    assert_eq!(b.apply_change(Side::Bid, 4_000, 2), Outcome::Applied);
}

#[test]
fn an_unreadable_update_on_the_wire_darkens_that_book_only() {
    let mut set = BookSet::new();
    let (a, b) = (set.intern("A", 100).unwrap(), set.intern("B", 100).unwrap());
    for asset in ["A", "B"] {
        let f = format!(r#"{{"event_type":"book","asset_id":"{asset}","bids":[{{"price":"0.40","size":"10"}}],"asks":[]}}"#);
        set.apply_frame(f.as_bytes());
    }
    // unparseable size, unknown side, off-grid price: three different ways to be unreadable
    for bad in [
        r#"{"asset_id":"A","price":"0.41","size":"lots","side":"BUY"}"#,
        r#"{"asset_id":"A","price":"0.41","size":"1","side":"HOLD"}"#,
    ] {
        set.apply_frame(br#"{"event_type":"book","asset_id":"A","bids":[{"price":"0.40","size":"10"}],"asks":[]}"#);
        assert!(set.book(a).is_ready());
        set.apply_frame(format!(r#"{{"event_type":"price_change","price_changes":[{bad}]}}"#).as_bytes());
        assert!(!set.book(a).is_ready(), "{bad}");
        assert!(set.book(b).is_ready(), "the other book is untouched");
    }
    assert_eq!(set.book(a).counters.rejected_bad_value, 2);
    assert_eq!(set.book(a).counters.went_dark, 2);
    assert_eq!(set.counters.bad_values, 2);

    set.apply_frame(br#"{"event_type":"price_change","price_changes":[{"asset_id":"B","price":"0.405","size":"1","side":"BUY"}]}"#);
    assert!(!set.book(b).is_ready(), "off-grid through the wire path darkens too");
}

#[test]
fn tick_size_change_clears_the_book_and_it_stays_not_ready_until_a_fresh_snapshot() {
    let mut b = ready_book(100);
    b.apply_change(Side::Bid, 5_500, 10);
    b.apply_change(Side::Ask, 6_000, 10);
    b.tick_size_change(Some(10)); // 0.01 -> 0.001
    assert!(!b.is_ready());
    assert_eq!(b.tick(), 10);
    assert_eq!(b.slots(), 999);
    assert_eq!((b.level_count(Side::Bid), b.level_count(Side::Ask)), (0, 0), "old levels were dropped, not rescaled");
    assert_eq!(b.apply_change(Side::Bid, 5_550, 3), Outcome::RejectedNotReady);
    assert_eq!(levels(&b, Side::Bid), vec![]);

    // a fresh snapshot makes it ready; the old 0.55 level does NOT come back
    b.begin_snapshot(Some(10));
    assert_eq!(b.snapshot_level(Side::Bid, 5_490, 7), Outcome::Applied);
    b.finish_snapshot(true);
    assert!(b.is_ready());
    assert_eq!(levels(&b, Side::Bid), vec![(5_490, 7)]);
    assert_eq!(b.apply_change(Side::Bid, 5_550, 3), Outcome::Applied); // 0.555 is on the 0.001 grid
    assert_eq!(b.apply_change(Side::Bid, 5_555, 3), Outcome::RejectedOffGrid); // 0.5555 is not
    assert_eq!(b.counters.tick_changes, 1);
    b.check_invariants().unwrap();
}

#[test]
fn tick_change_through_the_wire_path_does_the_same() {
    let mut set = BookSet::new();
    let id = set.intern("A", 100).unwrap();
    set.apply_frame(br#"{"event_type":"book","asset_id":"A","tick_size":"0.01","bids":[{"price":"0.55","size":"10"}],"asks":[]}"#);
    assert!(set.book(id).is_ready());
    set.apply_frame(br#"{"event_type":"tick_size_change","asset_id":"A","old_tick_size":"0.01","new_tick_size":"0.001"}"#);
    assert!(!set.book(id).is_ready());
    assert_eq!((set.book(id).tick(), set.book(id).level_count(Side::Bid)), (10, 0));
    set.apply_frame(br#"{"event_type":"price_change","price_changes":[{"asset_id":"A","price":"0.551","size":"4","side":"BUY"}]}"#);
    assert_eq!(set.book(id).counters.rejected_not_ready, 1);
    assert_eq!(set.book(id).level_count(Side::Bid), 0);
}

#[test]
fn after_a_reconnect_every_book_is_not_ready_and_empty_until_its_own_snapshot() {
    let mut set = BookSet::new();
    let (a, b) = (set.intern("A", 100).unwrap(), set.intern("B", 100).unwrap());
    for asset in ["A", "B"] {
        let f = format!(r#"{{"event_type":"book","asset_id":"{asset}","bids":[{{"price":"0.40","size":"10"}}],"asks":[{{"price":"0.60","size":"10"}}]}}"#);
        set.apply_frame(f.as_bytes());
    }
    assert_eq!(set.ready_count(), 2);
    set.mark_all_not_ready(); // the connection dropped and came back
    assert_eq!(set.ready_count(), 0);
    assert!(set.book(a).best_bid().is_none(), "stale levels must not be readable");
    // deltas arriving before the new snapshot are refused
    set.apply_frame(br#"{"event_type":"price_change","price_changes":[{"asset_id":"A","price":"0.41","size":"9","side":"BUY"}]}"#);
    assert_eq!(set.book(a).counters.rejected_not_ready, 1);
    // A gets its snapshot; B still waits
    set.apply_frame(br#"{"event_type":"book","asset_id":"A","bids":[{"price":"0.30","size":"1"}],"asks":[]}"#);
    assert!(set.book(a).is_ready() && !set.book(b).is_ready());
    assert_eq!(levels(set.book(a), Side::Bid), vec![(3_000, 1_000_000)]);
}

#[test]
fn an_update_for_a_not_ready_book_is_counted_and_not_applied() {
    let mut b = book(100); // fresh book: never snapshotted
    assert_eq!(b.apply_change(Side::Bid, 800, 5), Outcome::RejectedNotReady);
    assert_eq!(b.counters.rejected_not_ready, 1);
    assert_eq!(b.counters.applied, 0);
    assert!(b.best_bid().is_none());
}

#[test]
fn a_snapshot_containing_something_refused_leaves_the_book_not_ready() {
    let mut set = BookSet::new();
    let id = set.intern("A", 100).unwrap();
    set.apply_frame(br#"{"event_type":"book","asset_id":"A","bids":[{"price":"0.40","size":"1"},{"price":"0.405","size":"1"}],"asks":[]}"#);
    assert!(!set.book(id).is_ready());
    assert_eq!(set.book(id).counters.bad_snapshots, 1);
    assert_eq!(set.book(id).level_count(Side::Bid), 0, "no half-built book is left readable");
    // unparseable numbers are counted too
    set.apply_frame(br#"{"event_type":"book","asset_id":"A","bids":[{"price":"abc","size":"1"}],"asks":[]}"#);
    assert_eq!(set.counters.bad_values, 1);
    assert!(!set.book(id).is_ready());
}

#[test]
fn unknown_assets_and_garbage_are_counted_not_fatal() {
    let mut set = BookSet::new();
    set.intern("A", 100).unwrap();
    set.apply_frame(br#"{"event_type":"price_change","price_changes":[{"asset_id":"ZZZ","price":"0.4","size":"1","side":"BUY"}]}"#);
    set.apply_frame(b"INVALID OPERATION");
    set.apply_frame(b"PONG");
    set.apply_frame(br#"{"event_type":"book"}"#); // known event, missing asset_id
    set.apply_frame(br#"{"event_type":"last_trade_price","asset_id":"A","price":"0.5"}"#); // ignored on purpose
    assert_eq!(set.counters.unknown_asset, 1);
    assert_eq!(set.counters.parse_errors, 3);
    assert_eq!(set.counters.frames, 5);
}

#[test]
fn array_frames_and_single_object_frames_both_work() {
    let mut set = BookSet::new();
    let (a, b) = (set.intern("A", 100).unwrap(), set.intern("B", 100).unwrap());
    set.apply_frame(br#"[{"event_type":"book","asset_id":"A","bids":[],"asks":[]},{"event_type":"book","asset_id":"B","bids":[],"asks":[]}]"#);
    assert!(set.book(a).is_ready() && set.book(b).is_ready());
    set.mark_all_not_ready();
    set.apply_frame(br#"  {"event_type":"book","asset_id":"B","bids":[],"asks":[]}"#);
    assert!(!set.book(a).is_ready() && set.book(b).is_ready());
}

// ---- bitmap behaviour ----------------------------------------------------------

#[test]
fn best_is_found_correctly_when_it_empties_across_64_bit_word_boundaries() {
    // tick 10: index = price/10 - 1, so price 640 is index 63 and 650 is index 64.
    let mut b = ready_book(10);
    for p in [620, 630, 640, 650, 660, 2_000, 9_990] {
        b.apply_change(Side::Bid, p, 1);
        b.apply_change(Side::Ask, p, 1);
    }
    b.check_invariants().unwrap();
    assert_eq!(b.best_bid().unwrap().price, 9_990);
    assert_eq!(b.best_ask().unwrap().price, 620);
    // peel the best bid off one by one; each time the next best must be right
    for expect in [2_000, 660, 650, 640, 630, 620] {
        let top = b.best_bid().unwrap().price;
        b.apply_change(Side::Bid, top, 0);
        assert_eq!(b.best_bid().map(|l| l.price), Some(expect));
        b.check_invariants().unwrap();
    }
    b.apply_change(Side::Bid, 620, 0);
    assert_eq!(b.best_bid(), None);
    // and the ask side the other way
    for expect in [630, 640, 650, 660, 2_000, 9_990] {
        let top = b.best_ask().unwrap().price;
        b.apply_change(Side::Ask, top, 0);
        assert_eq!(b.best_ask().map(|l| l.price), Some(expect));
        b.check_invariants().unwrap();
    }
}

#[test]
fn levels_iterate_best_first_and_updates_replace_not_add() {
    let mut b = ready_book(100);
    for (p, s) in [(100, 1), (300, 3), (200, 2)] {
        b.apply_change(Side::Bid, p, s);
        b.apply_change(Side::Ask, p + 500, s);
    }
    assert_eq!(levels(&b, Side::Bid), vec![(300, 3), (200, 2), (100, 1)]);
    assert_eq!(levels(&b, Side::Ask), vec![(600, 1), (700, 2), (800, 3)]);
    b.apply_change(Side::Bid, 300, 9); // venue sends the NEW TOTAL, so this replaces
    assert_eq!(b.best_bid().unwrap().size, 9);
    assert_eq!(b.level_count(Side::Bid), 3);
}

#[test]
fn sizes_are_exact_integers_even_when_huge() {
    let mut b = ready_book(10);
    let big = parse_size("31142158.54").unwrap();
    b.apply_change(Side::Bid, 10, big);
    assert_eq!(b.best_bid().unwrap().size, 31_142_158_540_000);
    let tiny = parse_size("0.000001").unwrap();
    b.apply_change(Side::Bid, 20, tiny);
    assert_eq!(b.best_bid().unwrap().size, 1);
}

#[test]
fn an_illegal_tick_cannot_build_a_book() {
    assert!(Book::new(0).is_none());
    assert!(Book::new(30).is_none());
    assert!(Book::new(10_000).is_none());
    assert_eq!(Book::new(100).unwrap().slots(), 99);
    assert_eq!(Book::new(10).unwrap().slots(), 999);
    assert_eq!(Book::new(1).unwrap().slots(), 9_999);
}
