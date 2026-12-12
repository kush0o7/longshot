//! The disk-writer half of the recorder.
//!
//! Runs on its own blocking thread, fed by the bounded channel. It owns the
//! files: one per UTC hour, `<prefix>_YYYYMMDD_HH.ndjson`, opened in append
//! mode, each starting with a header line.
//!
//! Durability policy (the "lose at most a few messages" requirement):
//! * records are flushed to the OS whenever the queue runs dry, or after
//!   `flush_every_records` records or `flush_interval`, whichever comes first.
//!   A process crash or `kill -9` therefore loses at most that much;
//! * `sync_data` (to the physical disk) runs about once per `sync_interval`,
//!   at rotation and at exit, which bounds loss on power failure/OS crash.

use longshot_common::{record, record::Record, stats::Stats, timefmt};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering::Relaxed, Arc};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, error::TryRecvError};
use tracing::{error, info};

#[derive(Debug, Clone)]
pub struct WriterConfig {
    pub dir: PathBuf,
    pub prefix: String,
    pub wall_ns_at_mono0: u64,
    pub flush_every_records: usize,
    pub flush_interval: Duration,
    pub sync_interval: Duration,
}

impl WriterConfig {
    pub fn new(dir: impl Into<PathBuf>, prefix: impl Into<String>, wall_ns_at_mono0: u64) -> Self {
        Self {
            dir: dir.into(),
            prefix: prefix.into(),
            wall_ns_at_mono0,
            flush_every_records: 200,
            flush_interval: Duration::from_millis(250),
            sync_interval: Duration::from_secs(1),
        }
    }

    pub fn path_for(&self, wall_ns: u64) -> PathBuf {
        self.dir.join(format!("{}_{}.ndjson", self.prefix, timefmt::hour_stamp(wall_ns)))
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WriterSummary {
    pub records: u64,
    pub files: Vec<PathBuf>,
    pub errors: u64,
}

struct Open {
    bucket: u64,
    out: BufWriter<File>,
}

struct Writer {
    cfg: WriterConfig,
    stats: Arc<Stats>,
    cur: Option<Open>,
    line: Vec<u8>,
    pending: usize,
    last_flush: Instant,
    last_sync: Instant,
    summary: WriterSummary,
    last_err_log: Option<Instant>,
}

impl Writer {
    fn open(&mut self, bucket: u64, wall_ns: u64) -> io::Result<()> {
        fs::create_dir_all(&self.cfg.dir)?;
        let path = self.cfg.path_for(wall_ns);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let mut out = BufWriter::with_capacity(256 * 1024, file);
        self.line.clear();
        record::write_header(&mut self.line, self.cfg.wall_ns_at_mono0, std::process::id())?;
        out.write_all(&self.line)?;
        out.flush()?; // header is on disk before any record
        info!(file = %path.display(), "opened capture file");
        if !self.summary.files.contains(&path) {
            self.summary.files.push(path);
        }
        self.cur = Some(Open { bucket, out });
        Ok(())
    }

    fn close_current(&mut self) {
        if let Some(mut c) = self.cur.take() {
            if let Err(e) = c.out.flush().and_then(|_| c.out.get_ref().sync_all()) {
                self.note_error("closing file", &e);
            }
        }
    }

    fn note_error(&mut self, what: &str, e: &io::Error) {
        self.summary.errors += 1;
        self.stats.write_errors.fetch_add(1, Relaxed);
        // Don't spam the log if the disk is gone: one line per second.
        if self.last_err_log.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            error!(%e, "writer error while {what}");
            self.last_err_log = Some(Instant::now());
        }
    }

    fn write(&mut self, rec: &Record) {
        let bucket = timefmt::hour_bucket(rec.wall_ns);
        if self.cur.as_ref().is_none_or(|c| c.bucket != bucket) {
            self.close_current();
            if let Err(e) = self.open(bucket, rec.wall_ns) {
                self.note_error("opening file", &e);
                return; // record lost; counted. Retried on the next record.
            }
        }
        self.line.clear();
        if let Err(e) = rec.write_ndjson(&mut self.line) {
            self.note_error("encoding record", &e);
            return;
        }
        let Some(cur) = self.cur.as_mut() else { return };
        if let Err(e) = cur.out.write_all(&self.line) {
            self.note_error("writing record", &e);
            // The buffer may hold a partial line; abandon this handle so the
            // next record reopens cleanly (a torn line is tolerated by replay).
            self.cur = None;
            return;
        }
        self.summary.records += 1;
        self.stats.written.fetch_add(1, Relaxed);
        self.pending += 1;
        if self.pending >= self.cfg.flush_every_records || self.last_flush.elapsed() >= self.cfg.flush_interval {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.pending = 0;
        self.last_flush = Instant::now();
        let sync = self.last_sync.elapsed() >= self.cfg.sync_interval;
        let mut res = Ok(());
        if let Some(c) = self.cur.as_mut() {
            res = c.out.flush();
            if res.is_ok() && sync {
                res = c.out.get_ref().sync_data();
            }
        }
        if sync {
            self.last_sync = Instant::now();
        }
        if let Err(e) = res {
            self.note_error("flushing", &e);
            self.cur = None;
        }
    }
}

/// Drain `rx` to disk until every sender is gone, then flush, fsync and
/// return. Call from `spawn_blocking` (or a plain thread).
pub fn run_blocking(mut rx: mpsc::Receiver<Record>, cfg: WriterConfig, stats: Arc<Stats>) -> WriterSummary {
    let mut w = Writer {
        cfg,
        stats: stats.clone(),
        cur: None,
        line: Vec::with_capacity(64 * 1024),
        pending: 0,
        last_flush: Instant::now(),
        last_sync: Instant::now(),
        summary: WriterSummary::default(),
        last_err_log: None,
    };
    loop {
        let rec = match rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => {
                w.flush(); // queue is dry: make everything durable-to-OS now
                match rx.blocking_recv() {
                    Some(r) => r,
                    None => break,
                }
            }
            Err(TryRecvError::Disconnected) => break,
        };
        stats.queued.fetch_sub(1, Relaxed);
        w.write(&rec);
    }
    w.flush();
    w.close_current();
    w.summary
}

/// Capture files in `dir` for `prefix`, oldest first.
pub fn list_files(dir: &Path, prefix: &str) -> io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".ndjson"))
        })
        .collect();
    v.sort();
    Ok(v)
}
