//! The answer-key grader and the book viewer.

use bytes::Bytes;
use longshot_common::meta::{RunMeta, TokenMeta, META_VERSION};
use longshot_common::record::{write_header, Kind, Record};
use longshot_common::replay::Capture;
use longshot_recorder::answer_key::{grade, MAX_WAIT};
use longshot_recorder::viewer;
use std::collections::BTreeMap;
use std::path::Path;

struct Cap {
    text: String,
    seq: u64,
}

impl Cap {
    fn new() -> Self {
        let mut v = Vec::new();
        write_header(&mut v, 5, 1).unwrap();
        Cap { text: String::from_utf8(v).unwrap(), seq: 0 }
    }

    fn push(&mut self, kind: Kind, payload: &str) -> &mut Self {
        self.seq += 1;
        let mut v = Vec::new();
        Record { conn_id: 1, seq: self.seq, mono_ns: self.seq * 1_000_000, wall_ns: 1_797_062_468_000_000_000, kind, binary: false, payload: Bytes::from(payload.to_string()) }
            .write_ndjson(&mut v)
            .unwrap();
        self.text.push_str(&String::from_utf8(v).unwrap());
        self
    }

    fn subscribed(&mut self, assets: &[&str]) -> &mut Self {
        let list = serde_json::to_string(assets).unwrap();
        self.push(Kind::Ctl, &format!(r#"{{"event":"subscribed","assets":{list}}}"#))
    }

    fn book(&mut self, asset: &str, bids: &[(&str, &str)], asks: &[(&str, &str)]) -> &mut Self {
        let lv = |ls: &[(&str, &str)]| ls.iter().map(|(p, s)| format!(r#"{{"price":"{p}","size":"{s}"}}"#)).collect::<Vec<_>>().join(",");
        self.push(Kind::Msg, &format!(r#"{{"event_type":"book","asset_id":"{asset}","tick_size":"0.01","bids":[{}],"asks":[{}]}}"#, lv(bids), lv(asks)))
    }

    /// One price_change entry for `asset`, carrying the venue's claimed best prices.
    fn change(&mut self, asset: &str, side: &str, price: &str, size: &str, best_bid: &str, best_ask: &str) -> &mut Self {
        self.push(
            Kind::Msg,
            &format!(r#"{{"event_type":"price_change","price_changes":[{{"asset_id":"{asset}","price":"{price}","size":"{size}","side":"{side}","best_bid":"{best_bid}","best_ask":"{best_ask}"}}]}}"#),
        )
    }

    fn capture(&self) -> Capture {
        let mut c = Capture::default();
        c.ingest_str(Path::new("t"), &self.text).unwrap();
        c
    }
}

// ---- the grader ------------------------------------------------------------

#[test]
fn the_real_sample_capture_grades_clean() {
    let cap = longshot_common::replay::load(Path::new("tests/fixtures/sample_capture.ndjson")).unwrap();
    let g = grade(&cap);
    assert_eq!(g.report.mismatches(), 0, "{}", g.text);
    assert_eq!(g.report.initial_snapshots, 10);
    assert!(g.report.best_compared > 10, "{}", g.text);
}

#[test]
fn matching_venue_claims_pass_and_the_empty_side_sentinel_is_counted_not_hidden() {
    let mut c = Cap::new();
    c.subscribed(&["A"]).book("A", &[("0.40", "10")], &[]);
    // asks side is empty: the venue says best_ask "1"
    c.change("A", "BUY", "0.41", "5", "0.41", "1");
    // both sides populated and matching
    c.change("A", "SELL", "0.60", "5", "0.41", "0.60");
    let g = grade(&c.capture());
    let r = &g.report;
    assert_eq!((r.best_compared, r.best_matched_via_empty_sentinel, r.best_matched_exact, r.best_mismatched), (2, 1, 1, 0), "{}", g.text);
    assert_eq!(r.mismatches(), 0);
}

#[test]
fn a_venue_summary_that_runs_ahead_of_its_levels_is_explained_only_when_we_catch_up() {
    let mut c = Cap::new();
    c.subscribed(&["A"]).book("A", &[("0.40", "10"), ("0.42", "10")], &[("0.60", "10")]);
    // The venue already counts 0.42 as gone (best bid 0.40), but the removal arrives one message later.
    c.change("A", "SELL", "0.61", "3", "0.40", "0.60");
    c.change("A", "BUY", "0.42", "0", "0.40", "0.60");
    let g = grade(&c.capture());
    let r = &g.report;
    assert_eq!(r.best_mismatched, 1, "{}", g.text);
    assert_eq!(r.resolved_after[1], 1, "{}", g.text);
    assert_eq!(r.mismatches(), 0, "{}", g.text);
}

#[test]
fn a_venue_claim_our_book_never_reaches_is_reported_as_unexplained() {
    let mut c = Cap::new();
    c.subscribed(&["A"]).book("A", &[("0.40", "10")], &[("0.60", "10")]);
    // The venue insists best bid is 0.99. Our levels say 0.40, and keep saying it for longer than the window.
    for i in 0..=MAX_WAIT {
        c.change("A", "SELL", "0.70", &format!("{}", i + 1), "0.99", "0.60");
    }
    let g = grade(&c.capture());
    assert!(g.report.mismatch_unexplained >= 1, "{}", g.text);
    assert!(g.report.mismatches() > 0);
}

#[test]
fn a_wrong_book_is_caught_by_a_mid_stream_snapshot() {
    let mut c = Cap::new();
    c.subscribed(&["A"]).book("A", &[("0.40", "10")], &[("0.60", "10")]);
    // A delta we "missed" is simulated by the venue's next full snapshot disagreeing with our state.
    c.book("A", &[("0.40", "10"), ("0.41", "5")], &[("0.60", "10")]);
    let g = grade(&c.capture());
    assert_eq!((g.report.snapshots_compared, g.report.snapshots_matched), (1, 0), "{}", g.text);
    assert!(g.report.mismatches() > 0);
    // ...and an identical snapshot passes
    let mut ok = Cap::new();
    ok.subscribed(&["A"]).book("A", &[("0.40", "10")], &[("0.60", "10")]).book("A", &[("0.40", "10")], &[("0.60", "10")]);
    let g = grade(&ok.capture());
    assert_eq!((g.report.snapshots_compared, g.report.snapshots_matched), (1, 1), "{}", g.text);
}

#[test]
fn a_reconnect_makes_books_not_ready_so_deltas_are_not_graded_against_stale_state() {
    let mut c = Cap::new();
    c.subscribed(&["A"]).book("A", &[("0.40", "10")], &[("0.60", "10")]);
    c.push(Kind::Ctl, r#"{"event":"disconnect"}"#);
    c.subscribed(&["A"]); // new connection: nothing is trusted until its own snapshot
    c.change("A", "BUY", "0.41", "5", "0.41", "0.60");
    let g = grade(&c.capture());
    assert_eq!(g.report.best_compared, 0);
    assert_eq!(g.report.best_skipped_not_ready, 1, "{}", g.text);
}

// ---- the viewer ---------------------------------------------------------------

fn metas(question: &str, tokens: &[(&str, &str)]) -> Vec<RunMeta> {
    let mut t = BTreeMap::new();
    for (id, outcome) in tokens {
        t.insert(
            id.to_string(),
            TokenMeta { question: Some(question.into()), outcome: Some((*outcome).into()), end_date: Some("2026-12-31T00:00:00Z".into()), ..Default::default() },
        );
    }
    vec![RunMeta { v: META_VERSION, pid: 1, wall_ns_at_mono0: 5, created_wall_ns: 6, source: "gamma".into(), gamma_url: None, tokens: t, raw_gamma_pages: vec![] }]
}

const TOK_YES: &str = "1111111111111111111111";
const TOK_NO: &str = "2222222222222222222222";

#[test]
fn viewer_shows_question_levels_best_prices_spread_and_the_guide() {
    let mut c = Cap::new();
    c.subscribed(&[TOK_YES, TOK_NO]);
    let bids: Vec<(String, String)> = (1..=7).map(|i| (format!("0.{:02}", 40 + i), format!("{}", 1000 * i))).collect();
    let bids_ref: Vec<(&str, &str)> = bids.iter().map(|(p, s)| (p.as_str(), s.as_str())).collect();
    c.book(TOK_YES, &bids_ref, &[("0.50", "2500.5"), ("0.55", "10")]).book(TOK_NO, &[], &[]);
    let out = viewer::render(&c.capture(), &metas("Will it rain?", &[(TOK_YES, "Yes"), (TOK_NO, "No")]), "rain", 5).unwrap();
    assert!(out.contains("Will it rain?"), "{out}");
    assert!(out.contains("Outcome:  Yes") && out.contains("Outcome:  No"), "{out}");
    assert!(out.contains("Best bid: 0.47"), "{out}"); // highest of 0.41..0.47
    assert!(out.contains("Best ask: 0.50"), "{out}");
    assert!(out.contains("Spread:   0.03 (3 ticks)"), "{out}");
    assert!(out.contains("2,500.5"), "thousands separators: {out}");
    assert!(out.contains("47 ") && out.contains("0.43"), "top 5 bids 0.47..0.43: {out}");
    assert!(!out.contains("0.42  "), "only the top 5 levels are shown: {out}");
    assert!(out.contains("7 bids, 2 asks in total"), "{out}");
    assert!(out.contains("How to read this"), "{out}");
}

#[test]
fn viewer_finds_a_market_by_token_id_and_says_when_a_book_is_not_ready() {
    let mut c = Cap::new();
    c.subscribed(&[TOK_YES]).book(TOK_YES, &[("0.40", "1")], &[("0.60", "1")]);
    c.push(Kind::Ctl, r#"{"event":"disconnect"}"#);
    let out = viewer::render(&c.capture(), &metas("Q?", &[(TOK_YES, "Yes")]), TOK_YES, 5).unwrap();
    assert!(out.contains("NOT READY"), "{out}");
    assert!(out.contains("Best bid: none"), "stale levels must not be shown: {out}");
}

#[test]
fn viewer_reports_unknown_and_ambiguous_queries_clearly() {
    let mut c = Cap::new();
    c.subscribed(&[TOK_YES]).book(TOK_YES, &[], &[]);
    let cap = c.capture();
    let m = metas("Q?", &[(TOK_YES, "Yes")]);
    assert!(viewer::render(&cap, &m, "nonexistent market", 5).unwrap_err().contains("no market"));
    let unknown_id = "9999999999999999999999";
    assert!(viewer::render(&cap, &m, unknown_id, 5).unwrap().contains("not found in this capture"));

    let mut many = BTreeMap::new();
    for i in 0..6 {
        many.insert(format!("{i:0>12}"), TokenMeta { question: Some(format!("Same words {i}")), ..Default::default() });
    }
    let ambiguous = vec![RunMeta { tokens: many, ..m[0].clone() }];
    let err = viewer::render(&cap, &ambiguous, "same words", 5).unwrap_err();
    assert!(err.contains("6 markets match") && err.contains("be more specific"), "{err}");
}

// ---- the scoreboard (`markets`) and short numbers ------------------------------

fn scoreboard_cap() -> (Capture, Vec<RunMeta>) {
    let mut c = Cap::new();
    c.subscribed(&[TOK_YES, TOK_NO]);
    c.book(TOK_YES, &[("0.60", "100"), ("0.62", "50")], &[("0.65", "10")]);
    c.book(TOK_NO, &[], &[("0.38", "5")]); // one side empty
    (c.capture(), metas("Will it rain in a very long and detailed place called Springfield tomorrow afternoon?", &[(TOK_YES, "Yes"), (TOK_NO, "No")]))
}

#[test]
fn markets_lists_every_side_numbered_in_subscribe_order_with_prices_and_state() {
    let (cap, m) = scoreboard_cap();
    let out = viewer::markets(&cap, &m).unwrap();
    let yes = out.lines().find(|l| l.trim_start().starts_with("1 ")).expect(&out);
    let no = out.lines().find(|l| l.trim_start().starts_with("2 ")).expect(&out);
    assert!(yes.contains("Yes") && yes.contains("0.62") && yes.contains("0.65") && yes.contains("0.03") && yes.contains("ready"), "{yes}");
    assert!(no.contains("No") && no.contains("0.38") && no.contains(" - "), "empty side shows '-': {no}");
    assert!(yes.contains('…'), "long questions are clipped: {yes}");
    assert!(out.contains("2 of 2 ready"), "{out}");
    assert!(out.contains("How to read this list"), "{out}");
}

#[test]
fn markets_marks_a_book_not_ready_after_a_disconnect() {
    let (cap, m) = scoreboard_cap();
    let mut text = String::new();
    // same capture plus a disconnect at the end
    let mut c = Cap::new();
    c.subscribed(&[TOK_YES, TOK_NO]).book(TOK_YES, &[("0.60", "1")], &[]).book(TOK_NO, &[("0.30", "1")], &[]);
    c.push(Kind::Ctl, r#"{"event":"disconnect"}"#);
    text.push_str(&viewer::markets(&c.capture(), &m).unwrap());
    let _ = cap;
    assert!(text.matches("not ready").count() >= 2, "{text}");
    assert!(text.contains("0 of 2 ready"), "{text}");
}

#[test]
fn markets_needs_a_labelled_run() {
    let (cap, _) = scoreboard_cap();
    let err = viewer::markets(&cap, &[]).unwrap_err();
    assert!(err.contains("no labelled run") && err.contains("--duration-secs 60"), "{err}");
}

#[test]
fn book_accepts_the_short_number_from_the_markets_list() {
    let (cap, m) = scoreboard_cap();
    let one = viewer::render(&cap, &m, "1", 5).unwrap();
    assert!(one.contains("Outcome:  Yes") && one.contains("Best bid: 0.62"), "{one}");
    let two = viewer::render(&cap, &m, "2", 5).unwrap();
    assert!(two.contains("Outcome:  No") && two.contains("Best ask: 0.38"), "{two}");
    for bad in ["0", "3", "999"] {
        let e = viewer::render(&cap, &m, bad, 5).unwrap_err();
        assert!(e.contains("no market #") && e.contains("#1 to #2"), "{bad}: {e}");
    }
    assert!(viewer::render(&cap, &[], "1", 5).unwrap_err().contains("no labelled run"));
}
