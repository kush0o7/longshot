//! The allocation-free reader must mean EXACTLY what the reference parser means.
//!
//! Method: feed the same frames to two independent BookSets, one through the
//! reference path (`apply_frame`, serde_json) and one through the production
//! path (`apply_frame_fast`, which falls back to sonic-rs on anything unusual),
//! and require identical books and identical counters after EVERY frame.
//! The only counter allowed to differ is `fast_fallbacks` (that is the point).

use longshot_book::{BookSet, Side};

const REAL: &[u8] = include_bytes!("fixtures/real_snapshot_200.json");

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("{:0>77}", i + 1)).collect()
}

fn digest(set: &BookSet) -> String {
    let mut s = String::new();
    for i in 0..set.len() as u32 {
        let b = set.book(i);
        s += &format!("[{} r={} t={} {:?}", i, b.is_ready(), b.tick(), b.counters);
        for side in [Side::Bid, Side::Ask] {
            s += &format!(" {side:?}:");
            for l in b.levels(side) {
                s += &format!("{}@{},", l.price, l.size);
            }
        }
        s += "]";
    }
    let mut c = set.counters;
    c.fast_fallbacks = 0;
    c.targeted_hits = 0;
    c.targeted_declined = 0;
    s + &format!("{c:?}")
}

fn pair(assets: &[String]) -> (BookSet, BookSet) {
    let (mut a, mut b) = (BookSet::new(), BookSet::new());
    for x in assets {
        a.intern(x, 100);
        b.intern(x, 100);
    }
    (a, b)
}

fn same(frames: &[Vec<u8>], assets: &[String]) -> BookSet {
    let (mut reference, mut fast) = pair(assets);
    for (i, f) in frames.iter().enumerate() {
        reference.apply_frame(f);
        fast.apply_frame_fast(f);
        assert_eq!(digest(&reference), digest(&fast), "frame {i} made the two readers disagree:\n{}", String::from_utf8_lossy(&f[..f.len().min(600)]));
    }
    fast
}

#[test]
fn the_real_200_book_snapshot_gives_identical_books_with_no_fallback() {
    // Subscribe to the 200 real ids found in the fixture.
    let v: serde_json::Value = serde_json::from_slice(REAL).unwrap();
    let assets: Vec<String> = v.as_array().unwrap().iter().map(|b| b["asset_id"].as_str().unwrap().to_string()).collect();
    let fast = same(&[REAL.to_vec()], &assets);
    assert_eq!(fast.counters.fast_fallbacks, 0, "a normal real frame must stay on the fast path");
    assert_eq!(fast.ready_count(), 200);
}

fn snap(a: &str) -> String {
    format!(r#"{{"market":"0xm","asset_id":"{a}","timestamp":"1","hash":"h","bids":[{{"price":"0.40","size":"10"}},{{"price":"0.41","size":"3.5"}}],"asks":[{{"price":"0.60","size":"5"}}],"event_type":"book","tick_size":"0.01"}}"#)
}
fn pc(a: &str, p: &str, s: &str, side: &str) -> String {
    format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{a}","price":"{p}","size":"{s}","side":"{side}","hash":"h","best_bid":"0.4","best_ask":"0.6"}}],"timestamp":"2","event_type":"price_change"}}"#)
}

#[test]
fn hand_picked_awkward_frames_agree_with_the_reference() {
    let a = ids(2);
    let (x, y) = (&a[0], &a[1]);
    let frames: Vec<String> = vec![
        snap(x),
        pc(x, "0.42", "7", "BUY"),
        // fields reordered, extra unknown fields, whitespace
        format!(r#" {{ "event_type" : "price_change" , "zzz": [1,2,{{"a":null}}], "price_changes" : [ {{ "side":"SELL","size":"2","price":"0.61","asset_id":"{x}" }} ] }} "#),
        // null optional fields
        format!(r#"{{"event_type":"price_change","price_changes":[{{"asset_id":"{x}","price":"0.43","size":"1","side":"BUY","best_bid":null,"best_ask":null}}]}}"#),
        // price_changes null / missing -> Malformed
        r#"{"event_type":"price_change","price_changes":null}"#.into(),
        r#"{"event_type":"price_change"}"#.into(),
        // book without asset_id, null bids
        r#"{"event_type":"book","bids":null,"asks":[]}"#.into(),
        format!(r#"{{"event_type":"book","asset_id":"{y}","bids":null,"asks":null}}"#),
        // unknown event types, missing event type, null event type
        r#"{"event_type":"last_trade_price","asset_id":"1","price":"0.5"}"#.into(),
        r#"{"asset_id":"1"}"#.into(),
        r#"{"event_type":null}"#.into(),
        // tick size change, good and bad
        format!(r#"{{"event_type":"tick_size_change","asset_id":"{x}","new_tick_size":"0.001"}}"#),
        format!(r#"{{"event_type":"tick_size_change","asset_id":"{x}","new_tick_size":"0.003"}}"#),
        r#"{"event_type":"tick_size_change"}"#.into(),
        snap(x),
        // bad numbers: off-grid, too many decimals, empty, negative, exponent
        pc(x, "0.4234", "7", "BUY"),
        pc(x, "abc", "7", "BUY"),
        pc(x, "0.4", "", "BUY"),
        pc(x, "-0.4", "1", "SELL"),
        pc(x, "0.4", "1e3", "SELL"),
        pc(x, "0.4", "1", "HOLD"),
        pc("999", "0.4", "1", "BUY"), // unknown asset
        // multiple changes in one frame, several assets
        format!(r#"{{"event_type":"price_change","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"1","side":"BUY"}},{{"asset_id":"{y}","price":"0.45","size":"1","side":"BUY"}},{{"asset_id":"{x}","price":"0.46","size":"0","side":"SELL"}}]}}"#),
        // an ARRAY frame of books
        format!("[{},{}]", snap(x), snap(y)),
        "[]".into(),
        "[ ]".into(),
        "[{}]".into(),
        "{}".into(),
        // not objects / junk
        "[1,2,3]".into(),
        "null".into(),
        "123".into(),
        "\"text\"".into(),
        "PONG".into(),
        "".into(),
        "{\"event_type\":\"book\"".into(),
        format!("{} trailing", snap(x)),
        format!("{}{}", snap(x), snap(x)),
        // duplicates and escapes
        format!(r#"{{"event_type":"book","event_type":"book","asset_id":"{x}"}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[],"asks":[]}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[{{"price":"0.40","size":"1"}}],"asks":[]}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[{{"price":"0.40","size":"1","price":"0.41"}}],"asks":[]}}"#),
        // wrong types
        r#"{"event_type":"book","asset_id":5,"bids":[],"asks":[]}"#.to_string(),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[{{"price":0.4,"size":1}}],"asks":[]}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[{{"price":"0.4"}}],"asks":[]}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":{{}},"asks":[]}}"#),
        format!(r#"{{"event_type":"book","asset_id":"{x}","bids":[["0.4","1"]],"asks":[]}}"#),
        // invalid UTF-8 is covered separately below
    ];
    let bytes: Vec<Vec<u8>> = frames.into_iter().map(String::into_bytes).collect();
    let fast = same(&bytes, &a);
    assert!(fast.counters.fast_fallbacks > 0, "odd frames must be counted as fallbacks");
}

#[test]
fn invalid_utf8_and_binary_junk_agree_with_the_reference() {
    let a = ids(1);
    let mut bad = snap(&a[0]).into_bytes();
    let pos = bad.iter().position(|b| *b == b'h').unwrap();
    bad[pos] = 0xff;
    let frames = vec![bad, vec![0xff, 0xfe, 0x00], b"\x00\x01\x02".to_vec()];
    same(&frames, &a);
}

/// Deterministic fuzz: mutate known-good frames in ways the venue never does and demand agreement.
#[test]
fn fuzzed_mutations_of_real_looking_frames_agree_with_the_reference() {
    let a = ids(3);
    let mut rng = fastrand::Rng::with_seed(0xC0FFEE);
    let bases: Vec<String> = vec![snap(&a[0]), snap(&a[1]), pc(&a[0], "0.42", "7", "BUY"), pc(&a[1], "0.61", "0", "SELL"), format!("[{},{}]", snap(&a[0]), snap(&a[2])), format!(r#"{{"event_type":"tick_size_change","asset_id":"{}","new_tick_size":"0.001"}}"#, a[0])];
    let tokens = ["{", "}", "[", "]", ",", ":", "\"", "null", "0", "\"price\"", "\"size\"", "\"asset_id\"", "\"book\"", "\\", " ", "\n", "true", "1e5", "\"BUY\""];
    let mut frames: Vec<Vec<u8>> = Vec::new();
    for _ in 0..4000 {
        let mut f = bases[rng.usize(..bases.len())].clone().into_bytes();
        for _ in 0..rng.usize(1..4) {
            match rng.u8(..7) {
                0 if !f.is_empty() => {
                    let i = rng.usize(..f.len());
                    f.remove(i);
                }
                1 => {
                    let i = rng.usize(..=f.len());
                    f.splice(i..i, tokens[rng.usize(..tokens.len())].bytes());
                }
                2 if !f.is_empty() => {
                    let i = rng.usize(..f.len());
                    f[i] = rng.u8(32..127);
                }
                3 if f.len() > 2 => {
                    let n = rng.usize(1..f.len());
                    f.truncate(n);
                }
                4 if !f.is_empty() => {
                    // swap two bytes
                    let (i, j) = (rng.usize(..f.len()), rng.usize(..f.len()));
                    f.swap(i, j);
                }
                5 => {
                    // duplicate a chunk
                    if f.len() > 8 {
                        let i = rng.usize(..f.len() - 8);
                        let chunk: Vec<u8> = f[i..i + 8].to_vec();
                        f.splice(i..i, chunk);
                    }
                }
                _ => {
                    // swap two top-level-ish key/value pairs by textual replacement
                    let s = String::from_utf8_lossy(&f).replace("\"bids\"", "\"asks_\"").replace("\"size\"", "\"s1ze\"");
                    f = s.into_bytes();
                }
            }
        }
        frames.push(f);
    }
    let fast = same(&frames, &a);
    assert!(fast.counters.fast_fallbacks > 100, "the fuzz should exercise the fallback path a lot");
}

/// Reordered keys must NOT cause a fallback or a different answer: the venue puts event_type last.
#[test]
fn every_permutation_of_key_order_is_read_identically_without_fallback() {
    let a = ids(1);
    let x = &a[0];
    let parts = [r#""event_type":"price_change""#.to_string(), format!(r#""price_changes":[{{"asset_id":"{x}","price":"0.42","size":"7","side":"BUY"}}]"#), r#""market":"0xm""#.to_string(), r#""timestamp":"2""#.to_string()];
    let mut perms: Vec<Vec<usize>> = Vec::new();
    fn go(cur: &mut Vec<usize>, left: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if left.is_empty() {
            out.push(cur.clone());
            return;
        }
        for i in 0..left.len() {
            let v = left.remove(i);
            cur.push(v);
            go(cur, left, out);
            cur.pop();
            left.insert(i, v);
        }
    }
    go(&mut vec![], &mut (0..parts.len()).collect(), &mut perms);
    let frames: Vec<Vec<u8>> = perms.iter().map(|p| format!("{{{}}}", p.iter().map(|i| parts[*i].as_str()).collect::<Vec<_>>().join(",")).into_bytes()).collect();
    // seed the book so the changes can apply
    let (mut r, mut f) = pair(&a);
    r.apply_frame(snap(x).as_bytes());
    f.apply_frame_fast(snap(x).as_bytes());
    for fr in &frames {
        r.apply_frame(fr);
        f.apply_frame_fast(fr);
        assert_eq!(digest(&r), digest(&f));
    }
    assert_eq!(f.counters.fast_fallbacks, 0);
}

// ---- the price_change stencil ----

fn pc_multi(a: &[String]) -> String {
    let ch: Vec<String> = a.iter().enumerate().map(|(i, x)| format!(r#"{{"asset_id":"{x}","price":"0.{:02}","size":"{}.5","side":"{}","hash":"deadbeef","best_bid":"0.40","best_ask":"0.60"}}"#, 10 + i * 3, 5 + i, if i % 2 == 0 { "BUY" } else { "SELL" })).collect();
    format!(r#"{{"market":"0xm","price_changes":[{}],"timestamp":"1797","event_type":"price_change"}}"#, ch.join(","))
}

/// Three readers on every frame: reference, production with the stencil, production without it.
fn same3(frames: &[Vec<u8>], assets: &[String]) -> (BookSet, BookSet) {
    let (mut r, mut with) = pair(assets);
    let mut without = BookSet::new();
    without.targeted = false;
    for x in assets {
        without.intern(x, 100);
    }
    for (i, f) in frames.iter().enumerate() {
        r.apply_frame(f);
        with.apply_frame_fast(f);
        without.apply_frame_fast(f);
        let (a, b, c) = (digest(&r), digest(&with), digest(&without));
        assert!(a == b && b == c, "frame {i}: readers disagree\n{}", String::from_utf8_lossy(&f[..f.len().min(700)]));
    }
    (with, without)
}

#[test]
fn the_stencil_reads_normal_price_changes_and_agrees_with_the_reference() {
    let a = ids(5);
    let mut frames = vec![snap(&a[0]).into_bytes(), snap(&a[1]).into_bytes()];
    for k in 0..50 {
        frames.push(pc_multi(&a[..1 + k % 5]).into_bytes());
    }
    frames.push(br#"{"market":"0xm","price_changes":[],"timestamp":"1","event_type":"price_change"}"#.to_vec());
    let (with, without) = same3(&frames, &a);
    assert_eq!(with.counters.targeted_hits, 51, "all normal price_change frames use the stencil");
    assert_eq!(with.counters.targeted_declined, 0);
    assert_eq!(without.counters.targeted_hits, 0);
}

#[test]
fn the_stencil_declines_anything_off_pattern_and_the_answer_is_still_identical() {
    let a = ids(2);
    let x = &a[0];
    let ok = |extra_change: &str, extra_top: &str| format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3"{extra_change},"side":"BUY"}}],"timestamp":"1"{extra_top},"event_type":"price_change"}}"#).into_bytes();
    let frames: Vec<Vec<u8>> = vec![
        snap(x).into_bytes(),
        ok("", ""),
        ok(r#","hash":"abc""#, ""),
        ok(r#","best_bid":null"#, ""),               // null: general reader territory
        ok(r#","extra":"x""#, ""),                    // unknown key in a change
        ok("", r#","extra":"x""#),                    // unknown top-level key
        ok(r#","price":"0.46""#, ""),                 // duplicate key
        ok(r#","best_bid":"0.4\u0030""#, ""),          // escape
        ok(r#","hash":"caf\u00e9""#, "").to_vec(),
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3","side":"BUY"}}], "timestamp":"1","event_type":"price_change"}}"#).into_bytes(), // a space
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3","side":"BUY"}}],"timestamp":"1","event_type":"book"}}"#).into_bytes(),        // wrong event
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3","side":"BUY"}}],"timestamp":"1"}}"#).into_bytes(),                               // no event_type
        format!(r#"{{"event_type":"price_change","price_changes":[{{"side":"SELL","size":"2","price":"0.61","asset_id":"{x}"}}]}}"#).into_bytes(),                                // reordered, no market/timestamp
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3"}}],"timestamp":"1","event_type":"price_change"}}"#).into_bytes(),                  // missing side
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3","side":"BUY"}}],"timestamp":"1","event_type":"price_change"}} "#).into_bytes(), // trailing space
        format!(r#"{{"market":"0xm","price_changes":[{{"asset_id":"{x}","price":"0.45","size":"3","side":"BUY"}},],"timestamp":"1","event_type":"price_change"}}"#).into_bytes(), // trailing comma
        "{\"market\":\"0xm\",\"price_changes\":[{\"asset_id\":\"caf\u{e9}\",\"price\":\"0.45\",\"size\":\"3\",\"side\":\"BUY\"}],\"timestamp\":\"1\",\"event_type\":\"price_change\"}".as_bytes().to_vec(), // non-ASCII
    ];
    let (with, _) = same3(&frames, &a);
    assert_eq!(with.counters.targeted_hits, 3, "two plain frames plus the reordered one without market/timestamp fit the stencil exactly");
    assert!(with.counters.targeted_declined >= 5, "off-pattern price_change frames are counted: {}", with.counters.targeted_declined);
}

#[test]
fn fuzzed_price_change_frames_never_disagree_with_the_reference() {
    let a = ids(3);
    let mut rng = fastrand::Rng::with_seed(0x5EED);
    let bases: Vec<String> = (1..=3).map(|n| pc_multi(&a[..n])).collect();
    let toks = ["{", "}", "[", "]", ",", ":", "\"", "null", "0", " ", "\\", "\\u0041", "\"price\"", "\"asset_id\"", "\"BUY\"", "\"SELL\"", "\n"];
    let mut frames: Vec<Vec<u8>> = vec![snap(&a[0]).into_bytes(), snap(&a[1]).into_bytes(), snap(&a[2]).into_bytes()];
    for _ in 0..8000 {
        let mut f = bases[rng.usize(..bases.len())].clone().into_bytes();
        for _ in 0..rng.usize(0..3) {
            match rng.u8(..6) {
                0 if !f.is_empty() => {
                    let i = rng.usize(..f.len());
                    f.remove(i);
                }
                1 => {
                    let i = rng.usize(..=f.len());
                    f.splice(i..i, toks[rng.usize(..toks.len())].bytes());
                }
                2 if !f.is_empty() => {
                    let i = rng.usize(..f.len());
                    f[i] = rng.u8(32..127);
                }
                3 if f.len() > 2 => {
                    let n = rng.usize(1..f.len());
                    f.truncate(n);
                }
                4 => {
                    // swap two keys' names to reorder/duplicate fields
                    let s = String::from_utf8_lossy(&f).replacen("\"size\"", "\"price\"", 1);
                    f = s.into_bytes();
                }
                _ => {
                    // swap two bytes
                    if !f.is_empty() {
                        let (i, j) = (rng.usize(..f.len()), rng.usize(..f.len()));
                        f.swap(i, j);
                    }
                }
            }
        }
        frames.push(f);
    }
    let (with, _) = same3(&frames, &a);
    assert!(with.counters.targeted_hits > 500 && with.counters.targeted_declined > 100, "fuzz should exercise both paths: {:?}", with.counters);
}

/// Key order inside a change must not matter to the answer.
#[test]
fn every_key_order_inside_a_change_reads_the_same() {
    let a = ids(1);
    let x = &a[0];
    let parts = [format!(r#""asset_id":"{x}""#), r#""price":"0.45""#.to_string(), r#""size":"9""#.to_string(), r#""side":"SELL""#.to_string()];
    fn go(cur: &mut Vec<usize>, left: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if left.is_empty() {
            out.push(cur.clone());
            return;
        }
        for i in 0..left.len() {
            let v = left.remove(i);
            cur.push(v);
            go(cur, left, out);
            cur.pop();
            left.insert(i, v);
        }
    }
    let mut perms = Vec::new();
    go(&mut vec![], &mut (0..4).collect(), &mut perms);
    let mut frames = vec![snap(x).into_bytes()];
    for p in &perms {
        let body = p.iter().map(|i| parts[*i].as_str()).collect::<Vec<_>>().join(",");
        frames.push(format!(r#"{{"market":"0xm","price_changes":[{{{body}}}],"timestamp":"1","event_type":"price_change"}}"#).into_bytes());
    }
    let (with, _) = same3(&frames, &a);
    assert_eq!(with.counters.targeted_hits, 24);
}
