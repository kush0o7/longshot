//! Network-delay reading: round trips pair correctly and are never invented.

use longshot_common::replay::{self, RunId};
use longshot_recorder::network::{render, rtts, venue_clock_hint_ms};
use std::io::Write;

const WALL0: u64 = 1_800_000_000_000_000_000;

fn line(conn: u32, seq: u64, mono_ms: u64, kind: &str, payload: &str) -> String {
    let p = serde_json::to_string(payload).unwrap();
    format!(r#"{{"v":1,"conn":{conn},"seq":{seq},"mono_ns":{},"wall_ns":{},"kind":"{kind}","enc":"utf8","payload":{p}}}"#, mono_ms * 1_000_000, WALL0 + mono_ms * 1_000_000)
}

fn capture(lines: &[String]) -> (replay::Capture, RunId) {
    let dir = tempfile::tempdir().unwrap();
    let mut f = std::fs::File::create(dir.path().join("polymarket_20261212_00.ndjson")).unwrap();
    writeln!(f, r#"{{"v":1,"kind":"hdr","wall_ns_at_mono0":{WALL0},"pid":7}}"#).unwrap();
    for l in lines {
        writeln!(f, "{l}").unwrap();
    }
    drop(f);
    let cap = replay::load(dir.path()).unwrap();
    (cap, RunId { pid: 7, wall_ns_at_mono0: WALL0 })
}

fn ping(conn: u32, seq: u64, at_ms: u64) -> String {
    line(conn, seq, at_ms + 1, "ctl", &format!(r#"{{"event":"ping_sent","sent_mono_ns":{}}}"#, at_ms * 1_000_000))
}

#[test]
fn a_ping_pairs_with_the_next_pong_and_the_round_trip_is_exact() {
    let (cap, run) = capture(&[ping(1, 1, 10_000), line(1, 2, 10_042, "pong", "PONG"), ping(1, 3, 20_000), line(1, 4, 20_050, "pong", "PONG")]);
    let r = rtts(&cap, run);
    assert_eq!(r.samples_ns, vec![42_000_000, 50_000_000]);
    assert_eq!((r.pings, r.unanswered), (2, 0));
    assert_eq!(r.pong_gaps_ns, vec![10_008_000_000]);
}

#[test]
fn an_unanswered_ping_is_counted_not_paired_with_a_later_pong() {
    // second ping goes out before the first was answered; only the second gets the PONG
    let (cap, run) = capture(&[ping(1, 1, 10_000), ping(1, 2, 20_000), line(1, 3, 20_030, "pong", "PONG")]);
    let r = rtts(&cap, run);
    assert_eq!(r.samples_ns, vec![30_000_000]);
    assert_eq!(r.unanswered, 1);
}

#[test]
fn a_disconnect_with_a_ping_in_flight_counts_as_unanswered_and_pongs_never_cross_connections() {
    let (cap, run) = capture(&[ping(1, 1, 10_000), line(1, 2, 10_500, "ctl", r#"{"event":"disconnect"}"#), line(2, 3, 11_000, "pong", "PONG")]);
    let r = rtts(&cap, run);
    assert!(r.samples_ns.is_empty());
    assert_eq!(r.unanswered, 1);
}

#[test]
fn an_old_capture_without_pings_reports_regularity_and_says_it_cannot_give_a_round_trip() {
    let (cap, run) = capture(&[line(1, 1, 10_000, "pong", "PONG"), line(1, 2, 20_010, "pong", "PONG")]);
    let r = rtts(&cap, run);
    assert!(r.samples_ns.is_empty() && r.pings == 0);
    assert_eq!(r.pong_gaps_ns, vec![10_010_000_000]);
    let text = render(&cap);
    assert!(text.contains("CANNOT be measured") && text.contains("NOT round-trip time"), "{text}");
}

#[test]
fn the_venue_clock_hint_is_signed_and_labelled_rough() {
    let ts_ms = (WALL0 / 1_000_000) as i64;
    // venue stamped 30 ms before we saw it; another stamped 5 ms AFTER (clock offset!)
    let a = line(1, 1, 1000, "msg", &format!(r#"{{"event_type":"price_change","timestamp":"{}"}}"#, ts_ms + 1000 - 30));
    let b = line(1, 2, 2000, "msg", &format!(r#"{{"event_type":"price_change","timestamp":"{}"}}"#, ts_ms + 2000 + 5));
    let (cap, run) = capture(&[a, b]);
    let mut h = venue_clock_hint_ms(&cap, run);
    h.sort();
    assert_eq!(h, vec![-5, 30]);
    let text = render(&cap);
    assert!(text.contains("ROUGH") && text.contains("1 of 2 are negative"), "{text}");
}
