use bytes::Bytes;
use longshot_common::record::{Kind, Record};
use longshot_common::replay;
use longshot_common::stats::Stats;
use longshot_recorder::writer::{self, WriterConfig};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

const HOUR: u64 = 3_600_000_000_000;
// 2026-12-12T08:00:00Z
const T0: u64 = 1_797_062_400 * 1_000_000_000;

fn rec(seq: u64, wall_ns: u64) -> Record {
    Record {
        conn_id: 1,
        seq,
        mono_ns: seq * 1_000,
        wall_ns,
        kind: Kind::Msg,
        binary: false,
        payload: Bytes::from(format!("{{\"n\":{seq}}}")),
    }
}

#[test]
fn rotates_files_by_utc_hour_and_every_file_starts_with_a_header() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(64);
    let stats = Arc::new(Stats::default());
    // Records in hour 08, hour 08 again, then 09, then 11 (hour 10 had no traffic).
    for (seq, t) in [(1, T0 + 5), (2, T0 + HOUR - 1), (3, T0 + HOUR), (4, T0 + 3 * HOUR + 7)] {
        tx.try_send(rec(seq, t)).unwrap();
    }
    drop(tx);
    let s = writer::run_blocking(rx, WriterConfig::new(dir.path(), "polymarket", T0), stats);
    assert_eq!(s.records, 4);

    let names: Vec<String> = writer::list_files(dir.path(), "polymarket")
        .unwrap()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["polymarket_20261212_08.ndjson", "polymarket_20261212_09.ndjson", "polymarket_20261212_11.ndjson"]
    );
    for n in &names {
        let text = std::fs::read_to_string(dir.path().join(n)).unwrap();
        assert!(text.lines().next().unwrap().contains("\"kind\":\"hdr\""), "{n}");
    }
    let cap = replay::load(dir.path()).unwrap();
    assert_eq!(cap.headers.len(), 3);
    assert_eq!(cap.records.iter().map(|(_, r)| r.seq).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
}

#[test]
fn data_reaches_the_os_while_the_channel_is_still_open() {
    // The crash-safety property: we do not wait for shutdown to flush.
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(64);
    let stats = Arc::new(Stats::default());
    let cfg = WriterConfig::new(dir.path(), "polymarket", T0);
    let handle = std::thread::spawn(move || writer::run_blocking(rx, cfg, stats));

    for seq in 1..=5 {
        tx.try_send(rec(seq, T0 + seq)).unwrap();
    }
    std::thread::sleep(Duration::from_millis(400)); // writer is idle; sender still alive
    let cap = replay::load(dir.path()).unwrap(); // reads the file as another process would
    assert_eq!(cap.records.len(), 5, "records visible on disk before shutdown");

    drop(tx);
    assert_eq!(handle.join().unwrap().records, 5);
}

#[test]
fn restarting_in_the_same_hour_appends_and_adds_a_header() {
    let dir = tempfile::tempdir().unwrap();
    for (run, seq) in [(1u32, 1u64), (2, 1)] {
        let (tx, rx) = mpsc::channel(8);
        tx.try_send(rec(seq, T0 + 10 * run as u64)).unwrap();
        drop(tx);
        writer::run_blocking(rx, WriterConfig::new(dir.path(), "polymarket", T0 + run as u64), Arc::new(Stats::default()));
    }
    let cap = replay::load(dir.path()).unwrap();
    assert_eq!(cap.headers.len(), 2);
    assert_eq!(cap.records.len(), 2);
    // Same seq number twice is fine: they belong to different process runs.
    let a = replay::analyze(&cap, 15_000_000_000);
    assert_eq!(a.seq_out_of_order, 0);
}

#[test]
fn unwritable_directory_is_counted_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("file-not-dir");
    std::fs::write(&blocker, b"x").unwrap();
    let (tx, rx) = mpsc::channel(8);
    tx.try_send(rec(1, T0)).unwrap();
    tx.try_send(rec(2, T0 + 1)).unwrap();
    drop(tx);
    let stats = Arc::new(Stats::default());
    let s = writer::run_blocking(rx, WriterConfig::new(blocker.join("sub"), "polymarket", T0), stats.clone());
    assert_eq!(s.records, 0);
    assert_eq!(s.errors, 2);
    assert_eq!(stats.snapshot().write_errors, 2);
}
