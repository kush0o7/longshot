//! `verify` must never say OK for a capture that has holes.

use bytes::Bytes;
use longshot_common::record::{write_header, Kind, Record};
use longshot_recorder::verify::{verify_path, Verdict};
use std::path::Path;
use std::time::Duration;

const GAP: Duration = Duration::from_secs(15);

fn run(path: &str) -> Verdict {
    verify_path(Path::new(path), GAP)
}

fn rec(seq: u64, mono_s: u64, kind: Kind, payload: &str) -> Record {
    Record { conn_id: 1, seq, mono_ns: mono_s * 1_000_000_000, wall_ns: 0, kind, binary: false, payload: Bytes::from(payload.to_string()) }
}

fn write_capture(dir: &Path, name: &str, records: &[Record], tail: &str) -> std::path::PathBuf {
    let mut buf = Vec::new();
    write_header(&mut buf, 5, 1).unwrap();
    for r in records {
        r.write_ndjson(&mut buf).unwrap();
    }
    buf.extend_from_slice(tail.as_bytes());
    let p = dir.join(name);
    std::fs::write(&p, buf).unwrap();
    p
}

fn subscribed() -> Record {
    rec(1, 0, Kind::Ctl, r#"{"event":"subscribed","assets":["A"]}"#)
}

fn book() -> Record {
    rec(2, 0, Kind::Msg, r#"{"event_type":"book","asset_id":"A","bids":[],"asks":[]}"#)
}

// ---- step 1: snapshot after reconnect -------------------------------------

#[test]
fn reconnect_followed_by_a_fresh_snapshot_passes() {
    let v = run("tests/fixtures/reconnect_with_snapshot.ndjson");
    assert!(v.ok, "{}\n{:?}", v.report, v.problems);
    assert!(v.report.contains("snapshotted 3/3 (100%)"), "{}", v.report);
    assert!(v.report.contains("1 lost connection(s), 1 failed connect attempt(s)"), "{}", v.report);
    assert!(v.report.contains("explained by a logged disconnect"), "{}", v.report);
}

#[test]
fn reconnect_without_a_snapshot_fails() {
    let v = run("tests/fixtures/reconnect_without_snapshot.ndjson");
    assert!(!v.ok, "{}", v.report);
    assert!(v.problems.iter().any(|p| p.contains("without a complete fresh snapshot")), "{:?}", v.problems);
    assert!(v.report.contains("snapshotted 0/3 (0%)"), "{}", v.report);
    // The failure is about the snapshot, nothing else is wrong with this capture.
    assert_eq!(v.problems.len(), 1, "{:?}", v.problems);
}

#[test]
fn the_real_sample_capture_passes() {
    let v = run("tests/fixtures/sample_capture.ndjson");
    assert!(v.ok, "{}\n{:?}", v.report, v.problems);
    assert!(v.report.contains("snapshotted 10/10 (100%)"), "{}", v.report);
}

// ---- step 2: drops, write errors, silences all fail ------------------------

#[test]
fn a_dropped_record_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_capture(dir.path(), "a.ndjson", &[subscribed(), book(), rec(4, 1, Kind::Msg, "{}")], ""); // seq 3 missing
    let v = verify_path(&p, GAP);
    assert!(!v.ok);
    assert!(v.problems.iter().any(|p| p.contains("1 record(s) missing")), "{:?}", v.problems);
}

#[test]
fn an_unexplained_silence_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_capture(dir.path(), "a.ndjson", &[subscribed(), book(), rec(3, 60, Kind::Msg, "{}")], "");
    let v = verify_path(&p, GAP);
    assert!(!v.ok);
    assert!(v.problems.iter().any(|p| p.contains("1 silence(s)")), "{:?}", v.problems);
}

#[test]
fn a_torn_last_line_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_capture(dir.path(), "a.ndjson", &[subscribed(), book()], "{\"v\":1,\"conn\":1,\"seq\":3,\"mono");
    let v = verify_path(&p, GAP);
    assert!(!v.ok);
    assert!(v.problems.iter().any(|p| p.contains("torn line")), "{:?}", v.problems);
}

#[test]
fn out_of_order_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_capture(dir.path(), "a.ndjson", &[subscribed(), rec(5, 0, Kind::Msg, "{}"), book()], "");
    let v = verify_path(&p, GAP);
    assert!(!v.ok);
    assert!(v.problems.iter().any(|p| p.contains("out of sequence")), "{:?}", v.problems);
}

#[test]
fn a_clean_capture_passes_and_empty_or_unreadable_ones_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let ok = write_capture(dir.path(), "ok.ndjson", &[subscribed(), book(), rec(3, 5, Kind::Pong, "PONG")], "");
    assert!(verify_path(&ok, GAP).ok);

    let empty = write_capture(dir.path(), "empty.ndjson", &[], "");
    let v = verify_path(&empty, GAP);
    assert!(!v.ok && v.problems.iter().any(|p| p.contains("no data records")), "{:?}", v.problems);

    let garbage = dir.path().join("bad.ndjson");
    std::fs::write(&garbage, "this is not json\n{\"v\":1}\n").unwrap();
    let v = verify_path(&garbage, GAP);
    assert!(!v.ok && v.problems.iter().any(|p| p.contains("unreadable")), "{:?}", v.problems);
}

#[test]
fn a_run_that_ends_disconnected_fails() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_capture(
        dir.path(),
        "a.ndjson",
        &[subscribed(), book(), rec(3, 1, Kind::Ctl, r#"{"event":"disconnect","reason":"x"}"#)],
        "",
    );
    let v = verify_path(&p, GAP);
    assert!(!v.ok);
    assert!(v.problems.iter().any(|p| p.contains("ended while disconnected")), "{:?}", v.problems);
}

// ---- run labels (metadata) ---------------------------------------------------

#[test]
fn a_capture_without_a_metadata_file_warns_but_still_passes() {
    let dir = tempfile::tempdir().unwrap();
    write_capture(dir.path(), "polymarket_20261212_08.ndjson", &[subscribed(), book()], "");
    let v = verify_path(dir.path(), GAP);
    assert!(v.ok, "{:?}", v.problems);
    assert_eq!(v.warnings.len(), 1, "{:?}", v.warnings);
    assert!(v.warnings[0].contains("no metadata file for run pid 1"), "{:?}", v.warnings);
}

#[test]
fn the_warning_disappears_when_the_matching_metadata_file_exists() {
    use longshot_common::meta::{self, RunMeta, META_VERSION};
    let dir = tempfile::tempdir().unwrap();
    write_capture(dir.path(), "polymarket_20261212_08.ndjson", &[subscribed(), book()], "");
    // write_capture's header is (wall_ns_at_mono0 = 5, pid = 1)
    let m = RunMeta {
        v: META_VERSION,
        pid: 1,
        wall_ns_at_mono0: 5,
        created_wall_ns: 6,
        source: "gamma".into(),
        gamma_url: None,
        tokens: Default::default(),
        raw_gamma_pages: vec![],
    };
    meta::write_atomic(dir.path(), &m).unwrap();
    let v = verify_path(dir.path(), GAP);
    assert!(v.ok && v.warnings.is_empty(), "{:?} {:?}", v.problems, v.warnings);

    // a metadata file for some OTHER run does not count
    std::fs::remove_file(dir.path().join(meta::file_name(m.run_id()))).unwrap();
    let other = RunMeta { pid: 2, ..m };
    meta::write_atomic(dir.path(), &other).unwrap();
    assert_eq!(verify_path(dir.path(), GAP).warnings.len(), 1);
}
