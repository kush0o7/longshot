//! `verify`: decide whether a capture is trustworthy.
//!
//! A capture passes only if ALL of these hold:
//!   * nothing was dropped (no holes in `seq`), no write errors (which also show as holes)
//!   * nothing is out of order, no monotonic-clock regressions, no torn lines
//!   * every silence > the threshold is explained by a logged disconnect
//!   * every connection that received data (and the last connection of every run)
//!     got a fresh book snapshot for ALL assets it subscribed to, and no
//!     `price_change` arrived before its asset's book
//!   * no run ended while disconnected, and the capture is not empty

use longshot_common::meta::{self, RunMeta};
use longshot_common::replay::{self, Analysis, Capture, RunId};
use std::collections::HashSet;
use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

pub struct Verdict {
    pub ok: bool,
    pub problems: Vec<String>,
    /// Worth knowing, but they do not fail the run.
    pub warnings: Vec<String>,
    pub report: String,
}

pub fn verify_path(path: &Path, gap_threshold: Duration) -> Verdict {
    match replay::load(path) {
        Ok(cap) => {
            let dir = if path.is_dir() { path } else { path.parent().unwrap_or(Path::new(".")) };
            let metas = meta::load_dir(dir);
            let mut v = evaluate(&cap, gap_threshold);
            v.warnings = missing_meta_warnings(&cap, &metas);
            v
        }
        Err(e) => {
            let problems = vec![format!("capture is unreadable: {e}")];
            Verdict { ok: false, report: format!("{}\n", problems[0]), problems, warnings: vec![] }
        }
    }
}

pub fn evaluate(cap: &Capture, gap_threshold: Duration) -> Verdict {
    let a = replay::analyze(cap, gap_threshold.as_nanos() as u64);
    let problems = problems(cap, &a, gap_threshold);
    Verdict { ok: problems.is_empty(), report: render(cap, &a, gap_threshold), problems, warnings: vec![] }
}

/// One warning per run in the capture that has no label file next to it.
fn missing_meta_warnings(cap: &Capture, metas: &[RunMeta]) -> Vec<String> {
    let known: HashSet<RunId> = metas.iter().map(RunMeta::run_id).collect();
    let mut runs: Vec<RunId> = cap.records.iter().map(|(id, _)| *id).collect();
    runs.sort();
    runs.dedup();
    runs.into_iter()
        .filter(|r| !known.contains(r))
        .map(|r| {
            format!(
                "no metadata file for run pid {} (expected {}); tokens in this run cannot be labelled with market questions",
                r.pid,
                meta::file_name(r)
            )
        })
        .collect()
}

fn problems(cap: &Capture, a: &Analysis, gap: Duration) -> Vec<String> {
    let mut p = Vec::new();
    if a.data_records == 0 {
        p.push("no data records at all".to_string());
    }
    if a.dropped_records() > 0 {
        p.push(format!(
            "{} record(s) missing from the sequence ({} hole(s)): dropped on a full queue or lost to a write error",
            a.dropped_records(),
            a.seq_holes.len()
        ));
    }
    if a.seq_out_of_order > 0 {
        p.push(format!("{} record(s) out of sequence order", a.seq_out_of_order));
    }
    if a.mono_went_backwards > 0 {
        p.push(format!("monotonic clock went backwards {} time(s)", a.mono_went_backwards));
    }
    if cap.truncated_tails > 0 {
        p.push(format!("{} file(s) end in a torn line (crash or write error mid-record)", cap.truncated_tails));
    }
    if a.unexplained_gaps() > 0 {
        p.push(format!("{} silence(s) longer than {}s with no logged disconnect", a.unexplained_gaps(), gap.as_secs()));
    }
    if a.coverage_failures() > 0 {
        p.push(format!("{} connection(s) without a complete fresh snapshot", a.coverage_failures()));
    }
    if a.runs_ended_disconnected > 0 {
        p.push(format!("{} run(s) ended while disconnected", a.runs_ended_disconnected));
    }
    p
}

fn render(cap: &Capture, a: &Analysis, gap: Duration) -> String {
    let mut o = String::new();
    let runs = {
        let mut r: Vec<_> = cap.records.iter().map(|(id, _)| *id).collect();
        r.dedup();
        r.sort();
        r.dedup();
        r.len()
    };
    let _ = writeln!(o, "process runs:          {runs}   (file headers: {})", cap.headers.len());
    let _ = writeln!(o, "data records:          {}", a.data_records);
    let _ = writeln!(o, "pongs:                 {}", a.pongs);
    let _ = writeln!(o, "control records:       {}", a.ctl_records);
    let _ = writeln!(
        o,
        "connection events:     {} lost connection(s), {} failed connect attempt(s)",
        a.disconnects, a.connect_failures
    );
    let _ = writeln!(o, "torn last lines:       {}", cap.truncated_tails);
    let _ = writeln!(o, "seq out of order:      {}", a.seq_out_of_order);
    let _ = writeln!(o, "mono went backwards:   {}", a.mono_went_backwards);
    let _ = writeln!(o, "records dropped:       {} in {} hole(s)", a.dropped_records(), a.seq_holes.len());
    let _ = writeln!(o, "silences > {}s:        {} ({} unexplained)", gap.as_secs(), a.time_gaps.len(), a.unexplained_gaps());
    for g in &a.time_gaps {
        let _ = writeln!(
            o,
            "  {:>7.1}s between seq {} and {}  {}",
            g.duration_ns as f64 / 1e9,
            g.after_seq,
            g.before_seq,
            if g.explained { "explained by a logged disconnect" } else { "UNEXPLAINED" }
        );
    }
    let _ = writeln!(o, "snapshot coverage per connection (snapshotted / subscribed assets):");
    if a.connections.is_empty() {
        let _ = writeln!(o, "  (no connections found)");
    }
    for c in &a.connections {
        let _ = writeln!(o, "  {}", c.describe());
    }
    o
}
