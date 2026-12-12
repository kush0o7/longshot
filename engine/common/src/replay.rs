//! Read capture files back, and check them for gaps.

use crate::record::{Kind, Record};
use base64::{engine::general_purpose::STANDARD, Engine};
use bytes::Bytes;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Identity of one process run. Every file the run opens (hourly rotation,
/// reopen after an I/O error) carries a header with the same pair, so the pair
/// - not the number of headers - says which records belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunId {
    pub pid: u32,
    pub wall_ns_at_mono0: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub wall_ns_at_mono0: u64,
    pub pid: u32,
}

impl Header {
    pub fn run_id(&self) -> RunId {
        RunId { pid: self.pid, wall_ns_at_mono0: self.wall_ns_at_mono0 }
    }
}

#[derive(Debug, Default)]
pub struct Capture {
    /// Every header seen (one per file open).
    pub headers: Vec<Header>,
    /// Records in file order, each tagged with the run it belongs to.
    pub records: Vec<(RunId, Record)>,
    /// The final line of a file was cut off (crash mid-write). Ignored.
    pub truncated_tails: usize,
}

#[derive(Deserialize)]
struct Line {
    v: u32,
    kind: String,
    #[serde(default)]
    conn: u32,
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    mono_ns: u64,
    #[serde(default)]
    wall_ns: u64,
    #[serde(default)]
    enc: String,
    #[serde(default)]
    payload: String,
    #[serde(default)]
    wall_ns_at_mono0: u64,
    #[serde(default)]
    pid: u32,
}

fn bad(path: &Path, line_no: usize, msg: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{}:{line_no}: {msg}", path.display()))
}

impl Capture {
    /// Parse one file's contents and append to `self`.
    pub fn ingest_str(&mut self, path: &Path, text: &str) -> io::Result<()> {
        let ends_with_newline = text.ends_with('\n');
        let lines: Vec<&str> = text.lines().collect();
        let mut current_run: Option<RunId> = None;
        for (i, raw) in lines.iter().enumerate() {
            if raw.trim().is_empty() {
                continue;
            }
            let is_last = i + 1 == lines.len();
            let parsed: Result<Line, _> = serde_json::from_str(raw);
            let l = match parsed {
                Ok(l) => l,
                // A crash can cut the final line short; tolerate only that.
                Err(_) if is_last && !ends_with_newline => {
                    self.truncated_tails += 1;
                    continue;
                }
                Err(e) => return Err(bad(path, i + 1, e)),
            };
            if l.v != crate::record::FORMAT_VERSION {
                return Err(bad(path, i + 1, format!("unsupported format version {}", l.v)));
            }
            if l.kind == "hdr" {
                let h = Header { wall_ns_at_mono0: l.wall_ns_at_mono0, pid: l.pid };
                current_run = Some(h.run_id());
                self.headers.push(h);
                continue;
            }
            let kind = Kind::parse(&l.kind).ok_or_else(|| bad(path, i + 1, format!("unknown kind {}", l.kind)))?;
            let (payload, binary) = match l.enc.as_str() {
                "utf8" => (Bytes::from(l.payload.into_bytes()), false),
                // We only write b64 for binary frames. tungstenite rejects text
                // frames that are not valid UTF-8, so b64 means "binary frame".
                "b64" => {
                    let b = STANDARD.decode(l.payload.as_bytes()).map_err(|e| bad(path, i + 1, e))?;
                    (Bytes::from(b), true)
                }
                other => return Err(bad(path, i + 1, format!("unknown enc {other}"))),
            };
            let run = current_run.ok_or_else(|| bad(path, i + 1, "record before any header; cannot tell which run it belongs to"))?;
            self.records.push((
                run,
                Record { conn_id: l.conn, seq: l.seq, mono_ns: l.mono_ns, wall_ns: l.wall_ns, kind, binary, payload },
            ));
        }
        Ok(())
    }

    pub fn ingest_file(&mut self, path: &Path) -> io::Result<()> {
        let text = fs::read_to_string(path)?;
        self.ingest_str(path, &text)
    }
}

/// Load one file, or every `*.ndjson` in a directory in name (= time) order.
pub fn load(path: &Path) -> io::Result<Capture> {
    let mut files: Vec<PathBuf> = if path.is_dir() {
        let mut v: Vec<PathBuf> = fs::read_dir(path)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "ndjson"))
            .collect();
        v.sort();
        v
    } else {
        vec![path.to_path_buf()]
    };
    files.dedup();
    let mut cap = Capture::default();
    for f in &files {
        cap.ingest_file(f)?;
    }
    Ok(cap)
}

#[derive(Debug, PartialEq, Eq)]
pub struct TimeGap {
    pub run: RunId,
    pub after_seq: u64,
    pub before_seq: u64,
    pub duration_ns: u64,
    /// A disconnect / connect-failure control record sits inside the gap.
    pub explained: bool,
}

/// Did one connection get a fresh book snapshot for every asset it subscribed to?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnCoverage {
    pub run: RunId,
    pub conn_id: u32,
    /// Size of the asset list in the `subscribed` control record. `None` means
    /// there was no such record, or it did not list assets: coverage unknowable.
    pub subscribed: Option<usize>,
    /// Subscribed assets for which a `book` message arrived on this connection.
    pub snapshotted: usize,
    pub data_frames: u64,
    /// `price_change` entries for a subscribed asset seen before that asset's book.
    pub price_change_before_snapshot: u64,
    /// Last connection of its run: the run must not end without a snapshot.
    pub last_in_run: bool,
}

impl ConnCoverage {
    pub fn complete(&self) -> bool {
        matches!(self.subscribed, Some(n) if n > 0 && self.snapshotted == n) && self.price_change_before_snapshot == 0
    }

    /// A connection that subscribed but died before any data arrived, and was
    /// followed by another connection, is just an aborted attempt.
    pub fn aborted(&self) -> bool {
        self.subscribed.is_some() && self.data_frames == 0 && !self.last_in_run
    }

    pub fn failed(&self) -> bool {
        !self.aborted() && !self.complete()
    }

    pub fn describe(&self) -> String {
        let n = self.subscribed.map_or("?".to_string(), |n| n.to_string());
        let pct = match self.subscribed {
            Some(n) if n > 0 => format!("{:.0}%", 100.0 * self.snapshotted as f64 / n as f64),
            _ => "n/a".to_string(),
        };
        let status = if self.aborted() {
            "aborted before any data (next connection took over)".to_string()
        } else if self.subscribed.is_none() {
            "FAIL: this capture is from an older recorder version (its `subscribed` record has no asset list), so snapshot coverage cannot be checked. Move it to data_old/".to_string()
        } else if self.snapshotted < self.subscribed.unwrap_or(0) {
            "FAIL: missing snapshots".to_string()
        } else if self.price_change_before_snapshot > 0 {
            format!("FAIL: {} price_change(s) arrived before their book", self.price_change_before_snapshot)
        } else {
            "ok".to_string()
        };
        format!(
            "pid {} conn {:>3}: snapshotted {}/{} ({}), {} data frames  {}",
            self.run.pid, self.conn_id, self.snapshotted, n, pct, self.data_frames, status
        )
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Analysis {
    pub data_records: u64,
    pub pongs: u64,
    pub ctl_records: u64,
    /// Established connections that were lost.
    pub disconnects: u64,
    /// Connection attempts that never got going (e.g. wifi off).
    pub connect_failures: u64,
    /// Missing sequence numbers (records dropped before reaching disk).
    pub seq_holes: Vec<(u64, u64)>,
    pub seq_out_of_order: u64,
    pub mono_went_backwards: u64,
    pub time_gaps: Vec<TimeGap>,
    pub connections: Vec<ConnCoverage>,
    /// Runs whose last event was a disconnect with no data after it.
    pub runs_ended_disconnected: u64,
}

impl Analysis {
    pub fn unexplained_gaps(&self) -> usize {
        self.time_gaps.iter().filter(|g| !g.explained).count()
    }

    pub fn dropped_records(&self) -> u64 {
        self.seq_holes.iter().map(|(f, t)| t - f + 1).sum()
    }

    pub fn coverage_failures(&self) -> usize {
        self.connections.iter().filter(|c| c.failed()).count()
    }
}

struct ConnState {
    conn_id: u32,
    subscribed: Option<HashSet<String>>,
    booked: HashSet<String>,
    data_frames: u64,
    pc_before_book: u64,
}

impl ConnState {
    fn new(conn_id: u32) -> Self {
        Self { conn_id, subscribed: None, booked: HashSet::new(), data_frames: 0, pc_before_book: 0 }
    }

    fn needs_parsing(&self) -> bool {
        self.subscribed.as_ref().is_some_and(|s| self.booked.len() < s.len())
    }

    /// Fold one venue frame into the snapshot bookkeeping. A frame is either
    /// one JSON object or an array of them (the opening snapshot).
    fn observe_frame(&mut self, payload: &[u8]) {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) else { return };
        let items: &[serde_json::Value] = match &v {
            serde_json::Value::Array(a) => a,
            one => std::slice::from_ref(one),
        };
        let Some(subscribed) = self.subscribed.as_ref() else { return };
        for it in items {
            match it.get("event_type").and_then(|e| e.as_str()) {
                Some("book") => {
                    if let Some(id) = it.get("asset_id").and_then(|a| a.as_str()) {
                        if subscribed.contains(id) {
                            self.booked.insert(id.to_string());
                        }
                    }
                }
                Some("price_change") => {
                    let changes = it.get("price_changes").and_then(|c| c.as_array());
                    for c in changes.into_iter().flatten() {
                        if let Some(id) = c.get("asset_id").and_then(|a| a.as_str()) {
                            if subscribed.contains(id) && !self.booked.contains(id) {
                                self.pc_before_book += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct RunState {
    prev_seq: Option<u64>,
    prev_frame: Option<(u64, u64)>, // (mono_ns, seq) of the last msg/pong
    disconnect_since_last_frame: bool,
    conns: Vec<ConnState>,
}

impl RunState {
    fn conn(&mut self, conn_id: u32) -> &mut ConnState {
        if let Some(i) = self.conns.iter().position(|c| c.conn_id == conn_id) {
            &mut self.conns[i]
        } else {
            self.conns.push(ConnState::new(conn_id));
            let last = self.conns.len() - 1;
            &mut self.conns[last]
        }
    }
}

/// The `event` name and parsed JSON of a control record.
fn ctl_event(r: &Record) -> Option<(String, serde_json::Value)> {
    let v: serde_json::Value = serde_json::from_slice(&r.payload).ok()?;
    let e = v.get("event")?.as_str()?.to_owned();
    Some((e, v))
}

/// Check ordering, find silent stretches longer than `gap_threshold_ns`, and
/// check snapshot coverage per connection. Everything is tracked per run (see
/// [`RunId`]), so file boundaries inside one run are invisible to the checks.
///
/// Silence is measured between consecutive msg/pong frames. Heartbeats arrive
/// about every 10 s, so a long silence means a stall or outage; it is
/// "explained" if we logged a disconnect or connect failure inside it.
pub fn analyze(cap: &Capture, gap_threshold_ns: u64) -> Analysis {
    let mut a = Analysis::default();
    let mut order: Vec<RunId> = Vec::new();
    let mut runs: HashMap<RunId, RunState> = HashMap::new();

    for (run_id, r) in &cap.records {
        match r.kind {
            Kind::Msg => a.data_records += 1,
            Kind::Pong => a.pongs += 1,
            Kind::Ctl => a.ctl_records += 1,
        }
        if !runs.contains_key(run_id) {
            order.push(*run_id);
        }
        let st = runs.entry(*run_id).or_default();

        if let Some(ps) = st.prev_seq {
            if r.seq <= ps {
                a.seq_out_of_order += 1;
            } else if r.seq > ps + 1 {
                a.seq_holes.push((ps + 1, r.seq - 1));
            }
        }
        st.prev_seq = Some(r.seq);

        match r.kind {
            Kind::Ctl => {
                match ctl_event(r) {
                    Some((e, _)) if e == "disconnect" || e == "connect_failed" => {
                        if e == "disconnect" {
                            a.disconnects += 1;
                        } else {
                            a.connect_failures += 1;
                        }
                        st.disconnect_since_last_frame = true;
                    }
                    Some((e, v)) if e == "subscribed" => {
                        let conn = st.conn(r.conn_id);
                        conn.subscribed = v.get("assets").and_then(|x| x.as_array()).map(|arr| {
                            arr.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()
                        });
                    }
                    _ => {}
                }
                continue;
            }
            Kind::Msg => {
                let conn = st.conn(r.conn_id);
                conn.data_frames += 1;
                if conn.needs_parsing() {
                    conn.observe_frame(&r.payload);
                }
            }
            Kind::Pong => {}
        }

        if let Some((pmono, pseq)) = st.prev_frame {
            if r.mono_ns < pmono {
                a.mono_went_backwards += 1;
            } else if r.mono_ns - pmono > gap_threshold_ns {
                a.time_gaps.push(TimeGap {
                    run: *run_id,
                    after_seq: pseq,
                    before_seq: r.seq,
                    duration_ns: r.mono_ns - pmono,
                    explained: st.disconnect_since_last_frame,
                });
            }
        }
        st.prev_frame = Some((r.mono_ns, r.seq));
        st.disconnect_since_last_frame = false;
    }

    for id in order {
        let Some(st) = runs.remove(&id) else { continue };
        if st.disconnect_since_last_frame {
            a.runs_ended_disconnected += 1;
        }
        let n = st.conns.len();
        for (i, c) in st.conns.into_iter().enumerate() {
            a.connections.push(ConnCoverage {
                run: id,
                conn_id: c.conn_id,
                subscribed: c.subscribed.as_ref().map(HashSet::len),
                snapshotted: c.booked.len(),
                data_frames: c.data_frames,
                price_change_before_snapshot: c.pc_before_book,
                last_in_run: i + 1 == n,
            });
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAP: u64 = 15_000_000_000;

    fn rc(seq: u64, mono_s: u64, conn: u32, kind: Kind, payload: &str) -> String {
        let mut v = Vec::new();
        Record {
            conn_id: conn,
            seq,
            mono_ns: mono_s * 1_000_000_000,
            wall_ns: 0,
            kind,
            binary: false,
            payload: Bytes::copy_from_slice(payload.as_bytes()),
        }
        .write_ndjson(&mut v)
        .unwrap();
        String::from_utf8(v).unwrap()
    }

    fn r(seq: u64, mono_s: u64, kind: Kind, payload: &str) -> String {
        rc(seq, mono_s, 1, kind, payload)
    }

    fn header(wall: u64, pid: u32) -> String {
        let mut v = Vec::new();
        crate::record::write_header(&mut v, wall, pid).unwrap();
        String::from_utf8(v).unwrap()
    }

    fn cap(lines: &[String]) -> Capture {
        let mut text = header(5, 1);
        for l in lines {
            text.push_str(l);
        }
        let mut c = Capture::default();
        c.ingest_str(Path::new("t"), &text).unwrap();
        c
    }

    // ---- basics --------------------------------------------------------

    #[test]
    fn roundtrips_records_and_header() {
        let c = cap(&[r(1, 0, Kind::Msg, "{\"a\":\"x\ny\"}"), r(2, 1, Kind::Pong, "PONG")]);
        assert_eq!(c.headers, vec![Header { wall_ns_at_mono0: 5, pid: 1 }]);
        assert_eq!(c.records.len(), 2);
        assert_eq!(&c.records[0].1.payload[..], b"{\"a\":\"x\ny\"}");
    }

    #[test]
    fn clean_stream_has_no_findings() {
        let c = cap(&[r(1, 0, Kind::Msg, "a"), r(2, 5, Kind::Pong, "PONG"), r(3, 10, Kind::Msg, "b")]);
        let a = analyze(&c, GAP);
        assert!(a.seq_holes.is_empty() && a.time_gaps.is_empty() && a.seq_out_of_order == 0);
        assert_eq!((a.data_records, a.pongs), (2, 1));
    }

    #[test]
    fn dropped_records_show_up_as_seq_holes() {
        let c = cap(&[r(1, 0, Kind::Msg, "a"), r(5, 1, Kind::Msg, "b")]);
        let a = analyze(&c, GAP);
        assert_eq!(a.seq_holes, vec![(2, 4)]);
        assert_eq!(a.dropped_records(), 3);
    }

    #[test]
    fn long_silence_is_flagged_unless_a_disconnect_explains_it() {
        let silent = cap(&[r(1, 0, Kind::Msg, "a"), r(2, 60, Kind::Msg, "b")]);
        assert_eq!(analyze(&silent, GAP).unexplained_gaps(), 1);

        let explained = cap(&[
            r(1, 0, Kind::Msg, "a"),
            r(2, 40, Kind::Ctl, "{\"event\":\"disconnect\",\"reason\":\"watchdog\"}"),
            r(3, 60, Kind::Msg, "b"),
        ]);
        let a = analyze(&explained, GAP);
        assert_eq!((a.time_gaps.len(), a.unexplained_gaps(), a.disconnects), (1, 0, 1));
    }

    #[test]
    fn failed_connects_and_real_disconnects_are_counted_separately() {
        let c = cap(&[
            r(1, 0, Kind::Msg, "a"),
            r(2, 10, Kind::Ctl, "{\"event\":\"disconnect\"}"),
            r(3, 20, Kind::Ctl, "{\"event\":\"connect_failed\"}"),
            r(4, 30, Kind::Ctl, "{\"event\":\"connect_failed\"}"),
            r(5, 40, Kind::Msg, "b"),
        ]);
        let a = analyze(&c, GAP);
        assert_eq!((a.disconnects, a.connect_failures), (1, 2));
        assert_eq!(a.unexplained_gaps(), 0);
    }

    #[test]
    fn a_run_that_ends_while_disconnected_is_flagged() {
        let ended = cap(&[r(1, 0, Kind::Msg, "a"), r(2, 5, Kind::Ctl, "{\"event\":\"disconnect\"}")]);
        assert_eq!(analyze(&ended, GAP).runs_ended_disconnected, 1);
        let fine = cap(&[
            r(1, 0, Kind::Msg, "a"),
            r(2, 5, Kind::Ctl, "{\"event\":\"disconnect\"}"),
            r(3, 6, Kind::Msg, "b"),
            r(4, 7, Kind::Ctl, "{\"event\":\"shutdown\"}"),
        ]);
        assert_eq!(analyze(&fine, GAP).runs_ended_disconnected, 0);
    }

    #[test]
    fn truncated_last_line_is_tolerated_but_midfile_garbage_is_not() {
        let good = r(1, 0, Kind::Msg, "a");
        let cut = &good[..good.len() / 2]; // no trailing newline
        let mut c = Capture::default();
        c.ingest_str(Path::new("t"), &format!("{}{good}{cut}", header(5, 1))).unwrap();
        assert_eq!((c.records.len(), c.truncated_tails), (1, 1));

        let mut c = Capture::default();
        assert!(c.ingest_str(Path::new("t"), &format!("{}{cut}\n{good}", header(5, 1))).is_err());
    }

    #[test]
    fn records_before_any_header_are_rejected() {
        let mut c = Capture::default();
        assert!(c.ingest_str(Path::new("t"), &r(1, 0, Kind::Msg, "a")).is_err());
    }

    // ---- run identity (step 3) -----------------------------------------

    #[test]
    fn different_process_runs_are_analyzed_separately() {
        // Second run's mono clock restarts near 0 and seq restarts at 1.
        let mut text = header(5, 1);
        text.push_str(&r(1, 100, Kind::Msg, "x"));
        text.push_str(&r(2, 101, Kind::Msg, "x"));
        text.push_str(&header(9, 2));
        text.push_str(&r(1, 0, Kind::Msg, "x"));
        let mut c = Capture::default();
        c.ingest_str(Path::new("t"), &text).unwrap();
        let a = analyze(&c, GAP);
        assert_eq!((a.mono_went_backwards, a.seq_out_of_order), (0, 0));
        assert_eq!(c.records[0].0, RunId { pid: 1, wall_ns_at_mono0: 5 });
        assert_eq!(c.records[2].0, RunId { pid: 2, wall_ns_at_mono0: 9 });
    }

    #[test]
    fn problems_straddling_an_hourly_file_boundary_are_still_detected() {
        // One run, two files (hourly rotation): each file starts with the SAME header.
        let mut file1 = header(777, 42);
        for (seq, mono) in [(1, 10), (2, 11), (3, 12)] {
            file1.push_str(&r(seq, mono, Kind::Msg, "x"));
        }
        // File 2: seqs 4 and 5 never made it, and 60 s of silence passed.
        let mut file2 = header(777, 42);
        for (seq, mono) in [(6, 72), (7, 73)] {
            file2.push_str(&r(seq, mono, Kind::Msg, "x"));
        }
        let mut c = Capture::default();
        c.ingest_str(Path::new("h08"), &file1).unwrap();
        c.ingest_str(Path::new("h09"), &file2).unwrap();
        assert_eq!(c.headers.len(), 2, "two headers, but one run");
        let a = analyze(&c, GAP);
        assert_eq!(a.seq_holes, vec![(4, 5)], "seq hole across the boundary");
        assert_eq!(a.unexplained_gaps(), 1, "60 s silence across the boundary");
        assert_eq!(a.time_gaps[0].duration_ns, 60_000_000_000);
        assert_eq!((a.time_gaps[0].after_seq, a.time_gaps[0].before_seq), (3, 6));
    }

    // ---- binary flag (step 4) ------------------------------------------

    #[test]
    fn binary_frames_roundtrip_with_the_binary_flag() {
        for payload in [&[0xffu8, 0x00, 0xfe][..], b"valid utf8 but sent as binary"] {
            let rec = Record {
                conn_id: 2,
                seq: 7,
                mono_ns: 1,
                wall_ns: 2,
                kind: Kind::Msg,
                binary: true,
                payload: Bytes::copy_from_slice(payload),
            };
            let mut text = header(5, 1).into_bytes();
            rec.write_ndjson(&mut text).unwrap();
            let mut c = Capture::default();
            c.ingest_str(Path::new("t"), std::str::from_utf8(&text).unwrap()).unwrap();
            assert_eq!(c.records[0].1, rec, "write -> read must be identical, binary flag included");
            assert!(c.records[0].1.binary);
        }
    }

    #[test]
    fn text_frames_roundtrip_as_not_binary() {
        let c = cap(&[r(1, 0, Kind::Msg, "héllo")]);
        assert!(!c.records[0].1.binary);
    }

    // ---- snapshot coverage (step 1) ------------------------------------

    fn subscribed(seq: u64, mono: u64, conn: u32, assets: &[&str]) -> String {
        let list = serde_json::to_string(assets).unwrap();
        rc(seq, mono, conn, Kind::Ctl, &format!("{{\"event\":\"subscribed\",\"assets\":{list}}}"))
    }

    fn book(a: &str) -> String {
        format!("{{\"event_type\":\"book\",\"asset_id\":\"{a}\",\"bids\":[],\"asks\":[]}}")
    }

    fn price_change(a: &str) -> String {
        format!("{{\"event_type\":\"price_change\",\"price_changes\":[{{\"asset_id\":\"{a}\",\"price\":\"0.5\"}}]}}")
    }

    fn disconnect(seq: u64, mono: u64, conn: u32) -> String {
        rc(seq, mono, conn, Kind::Ctl, "{\"event\":\"disconnect\"}")
    }

    #[test]
    fn snapshot_as_one_array_then_snapshot_as_single_objects_after_reconnect_passes() {
        let c = cap(&[
            subscribed(1, 0, 1, &["A", "B"]),
            rc(2, 0, 1, Kind::Msg, &format!("[{},{}]", book("A"), book("B"))), // array form
            rc(3, 1, 1, Kind::Msg, &price_change("A")),
            disconnect(4, 2, 1),
            subscribed(5, 20, 2, &["A", "B"]),
            rc(6, 20, 2, Kind::Msg, &book("A")), // single-object form, one per frame
            rc(7, 20, 2, Kind::Msg, &book("B")),
            rc(8, 21, 2, Kind::Msg, &price_change("B")),
        ]);
        let a = analyze(&c, GAP);
        assert_eq!(a.connections.len(), 2);
        assert!(a.connections.iter().all(ConnCoverage::complete), "{:#?}", a.connections);
        assert_eq!(a.coverage_failures(), 0);
        assert_eq!((a.connections[1].snapshotted, a.connections[1].subscribed), (2, Some(2)));
    }

    #[test]
    fn reconnect_without_a_snapshot_fails() {
        let c = cap(&[
            subscribed(1, 0, 1, &["A", "B"]),
            rc(2, 0, 1, Kind::Msg, &format!("[{},{}]", book("A"), book("B"))),
            disconnect(3, 2, 1),
            subscribed(4, 20, 2, &["A", "B"]),
            rc(5, 20, 2, Kind::Msg, &price_change("A")), // deltas only: book state unknowable
            rc(6, 21, 2, Kind::Msg, &price_change("B")),
        ]);
        let a = analyze(&c, GAP);
        assert_eq!(a.coverage_failures(), 1);
        assert!(a.connections[1].failed());
        assert_eq!((a.connections[1].snapshotted, a.connections[1].price_change_before_snapshot), (0, 2));
    }

    #[test]
    fn partial_snapshot_fails() {
        let c = cap(&[subscribed(1, 0, 1, &["A", "B", "C"]), rc(2, 0, 1, Kind::Msg, &format!("[{},{}]", book("A"), book("B")))]);
        let a = analyze(&c, GAP);
        assert_eq!((a.connections[0].snapshotted, a.connections[0].subscribed), (2, Some(3)));
        assert_eq!(a.coverage_failures(), 1);
    }

    #[test]
    fn price_change_before_its_book_fails_even_if_the_book_arrives_later() {
        let c = cap(&[
            subscribed(1, 0, 1, &["A"]),
            rc(2, 0, 1, Kind::Msg, &price_change("A")),
            rc(3, 1, 1, Kind::Msg, &book("A")),
        ]);
        let a = analyze(&c, GAP);
        assert_eq!(a.connections[0].price_change_before_snapshot, 1);
        assert_eq!(a.coverage_failures(), 1);
    }

    #[test]
    fn book_and_price_change_in_the_same_array_frame_is_fine() {
        let c = cap(&[subscribed(1, 0, 1, &["A"]), rc(2, 0, 1, Kind::Msg, &format!("[{},{}]", book("A"), price_change("A")))]);
        assert_eq!(analyze(&c, GAP).coverage_failures(), 0);
    }

    #[test]
    fn unsubscribed_assets_do_not_count_as_coverage() {
        let c = cap(&[subscribed(1, 0, 1, &["A", "B"]), rc(2, 0, 1, Kind::Msg, &format!("[{},{}]", book("A"), book("ZZZ")))]);
        let a = analyze(&c, GAP);
        assert_eq!(a.connections[0].snapshotted, 1);
        assert_eq!(a.coverage_failures(), 1);
    }

    #[test]
    fn an_attempt_that_died_before_any_data_is_aborted_not_failed_unless_it_is_the_last() {
        let aborted_then_ok = cap(&[
            subscribed(1, 0, 1, &["A"]),
            rc(2, 0, 1, Kind::Msg, &book("A")),
            disconnect(3, 1, 1),
            subscribed(4, 5, 2, &["A"]), // died right after subscribing
            disconnect(5, 5, 2),
            subscribed(6, 9, 3, &["A"]),
            rc(7, 9, 3, Kind::Msg, &book("A")),
        ]);
        let a = analyze(&aborted_then_ok, GAP);
        assert!(a.connections[1].aborted());
        assert_eq!(a.coverage_failures(), 0);

        let ends_without_snapshot = cap(&[
            subscribed(1, 0, 1, &["A"]),
            rc(2, 0, 1, Kind::Msg, &book("A")),
            disconnect(3, 1, 1),
            subscribed(4, 5, 2, &["A"]), // run ends here
        ]);
        assert_eq!(analyze(&ends_without_snapshot, GAP).coverage_failures(), 1);
    }

    #[test]
    fn data_with_no_subscribed_asset_list_cannot_be_verified_and_fails() {
        let c = cap(&[rc(1, 0, 1, Kind::Msg, &book("A"))]);
        assert_eq!(analyze(&c, GAP).coverage_failures(), 1);
        // old-style record that only had a count
        let c = cap(&[rc(1, 0, 1, Kind::Ctl, "{\"event\":\"subscribed\",\"assets\":2}"), rc(2, 0, 1, Kind::Msg, &book("A"))]);
        assert_eq!(analyze(&c, GAP).coverage_failures(), 1);
    }

    #[test]
    fn non_json_frames_are_ignored_by_the_snapshot_check() {
        let c = cap(&[
            subscribed(1, 0, 1, &["A"]),
            rc(2, 0, 1, Kind::Msg, "INVALID OPERATION"),
            rc(3, 0, 1, Kind::Msg, &book("A")),
        ]);
        assert_eq!(analyze(&c, GAP).coverage_failures(), 0);
    }
}
