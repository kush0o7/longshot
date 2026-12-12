//! Replay tests.
//!
//! `tests/fixtures/sample_capture.ndjson` holds 41 real frames captured from
//! Polymarket's market channel on 2026-12-12 (the opening 10-book snapshot
//! array, then live `price_change` / `book` / `last_trade_price` frames),
//! wrapped in our record format together with control records and two PONGs.

use longshot_common::record::Kind;
use longshot_common::replay::{self, Capture};
use longshot_recorder::writer::{self, WriterConfig};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;

const FIXTURE: &str = "tests/fixtures/sample_capture.ndjson";

fn load_fixture() -> Capture {
    replay::load(Path::new(FIXTURE)).expect("fixture loads")
}

#[test]
fn fixture_has_the_expected_record_count_and_mix() {
    let cap = load_fixture();
    assert_eq!(cap.headers.len(), 1);
    assert_eq!(cap.headers[0].pid, 4242);
    assert_eq!(cap.truncated_tails, 0);
    assert_eq!(cap.records.len(), 46);
    let count = |k: Kind| cap.records.iter().filter(|(_, r)| r.kind == k).count();
    assert_eq!((count(Kind::Msg), count(Kind::Pong), count(Kind::Ctl)), (41, 2, 3));
}

#[test]
fn fixture_ordering_is_exact() {
    let cap = load_fixture();
    let seqs: Vec<u64> = cap.records.iter().map(|(_, r)| r.seq).collect();
    assert_eq!(seqs, (1..=46).collect::<Vec<u64>>(), "seq dense and strictly increasing");
    assert!(cap.records.windows(2).all(|w| w[0].1.mono_ns < w[1].1.mono_ns), "mono strictly increasing");
    assert!(cap.records.windows(2).all(|w| w[0].1.wall_ns <= w[1].1.wall_ns), "wall non-decreasing");
    let a = replay::analyze(&cap, 15_000_000_000);
    assert!(a.seq_holes.is_empty() && a.time_gaps.is_empty());
    assert_eq!(a.coverage_failures(), 0);
    assert_eq!((a.seq_out_of_order, a.mono_went_backwards), (0, 0));
}

#[test]
fn raw_payloads_survive_untouched() {
    let cap = load_fixture();
    let first_msg = cap.records.iter().find(|(_, r)| r.kind == Kind::Msg).unwrap().1.clone();
    // The venue's opening snapshot is an ARRAY of books, which its docs do not show.
    let v: serde_json::Value = serde_json::from_slice(&first_msg.payload).unwrap();
    assert_eq!(v.as_array().map(Vec::len), Some(10));
    let pong = cap.records.iter().find(|(_, r)| r.kind == Kind::Pong).unwrap();
    assert_eq!(&pong.1.payload[..], b"PONG");
}

#[tokio::test(flavor = "multi_thread")]
async fn fixture_survives_a_trip_through_the_writer_unchanged() {
    let cap = load_fixture();
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(8); // tiny on purpose: exercises backpressure-free draining
    let stats = Arc::new(longshot_common::stats::Stats::default());
    let cfg = WriterConfig::new(dir.path(), "polymarket", 1_797_062_460_000_000_000);
    let w = tokio::task::spawn_blocking({
        let stats = stats.clone();
        move || writer::run_blocking(rx, cfg, stats)
    });
    for (_, r) in &cap.records {
        stats.queued.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tx.send(r.clone()).await.unwrap(); // awaiting (not dropping) so the test is lossless
    }
    drop(tx);
    let summary = w.await.unwrap();
    assert_eq!(summary.records, 46);
    assert_eq!(summary.errors, 0);

    let back = replay::load(dir.path()).unwrap();
    let orig: Vec<_> = cap.records.iter().map(|(_, r)| r.clone()).collect();
    let got: Vec<_> = back.records.iter().map(|(_, r)| r.clone()).collect();
    assert_eq!(got, orig, "record-for-record identical, same order");
    assert_eq!(stats.snapshot().queued, 0);
}
