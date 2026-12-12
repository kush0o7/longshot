//! Run metadata: the labels that turn token ids into something a human can read.
//!
//! One file per recorder run, saved next to the capture:
//! `polymarket_meta_<wall_ns_at_mono0>_<pid>.json`. The `(pid, wall_ns_at_mono0)`
//! pair is the same run identity the capture headers carry, so `verify` can
//! match a capture to its labels.
//!
//! `raw_gamma_pages` holds the exact bytes the Gamma API returned (as strings),
//! so any field we did not think to extract today can still be recovered.

use crate::replay::RunId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const META_VERSION: u32 = 1;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenMeta {
    pub question: Option<String>,
    pub market_id: Option<String>,
    pub condition_id: Option<String>,
    pub slug: Option<String>,
    /// Name of the outcome this token represents ("Yes", "THE ONE", ...).
    pub outcome: Option<String>,
    pub end_date: Option<String>,
    /// As Gamma reports it, kept as text ("0.01", "0.001").
    pub tick_size: Option<String>,
    pub active: Option<bool>,
    pub closed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunMeta {
    pub v: u32,
    pub pid: u32,
    pub wall_ns_at_mono0: u64,
    /// When this file was written (wall clock, ns).
    pub created_wall_ns: u64,
    /// `"gamma"` (discovered) or `"cli-tokens"` (token ids given by hand, no labels).
    pub source: String,
    pub gamma_url: Option<String>,
    pub tokens: BTreeMap<String, TokenMeta>,
    pub raw_gamma_pages: Vec<String>,
}

impl RunMeta {
    pub fn run_id(&self) -> RunId {
        RunId { pid: self.pid, wall_ns_at_mono0: self.wall_ns_at_mono0 }
    }
}

pub fn file_name(run: RunId) -> String {
    format!("polymarket_meta_{}_{}.json", run.wall_ns_at_mono0, run.pid)
}

/// Write via a temporary file and a rename, so a crash never leaves a half file.
pub fn write_atomic(dir: &Path, meta: &RunMeta) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let final_path = dir.join(file_name(meta.run_id()));
    let tmp = dir.join(format!("{}.tmp", file_name(meta.run_id())));
    let bytes = serde_json::to_vec(meta).map_err(io::Error::other)?;
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &final_path)?;
    Ok(final_path)
}

pub fn read(path: &Path) -> io::Result<RunMeta> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", path.display())))
}

/// Every readable metadata file in `dir`. Unreadable ones are skipped.
pub fn load_dir(dir: &Path) -> Vec<RunMeta> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<RunMeta> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("polymarket_meta_") && n.ends_with(".json"))
        })
        .filter_map(|p| read(&p).ok())
        .collect();
    out.sort_by_key(|m| (m.wall_ns_at_mono0, m.pid));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RunMeta {
        let mut tokens = BTreeMap::new();
        tokens.insert(
            "123".to_string(),
            TokenMeta {
                question: Some("Will it rain?".into()),
                outcome: Some("Yes".into()),
                tick_size: Some("0.001".into()),
                active: Some(true),
                closed: Some(false),
                ..Default::default()
            },
        );
        RunMeta {
            v: META_VERSION,
            pid: 7,
            wall_ns_at_mono0: 99,
            created_wall_ns: 100,
            source: "gamma".into(),
            gamma_url: Some("https://example".into()),
            tokens,
            raw_gamma_pages: vec!["[{\"raw\":\"bytes \\\" kept\"}]\n".into()],
        }
    }

    #[test]
    fn roundtrip_through_disk_is_exact_including_raw_pages() {
        let dir = tempfile::tempdir().unwrap();
        let m = sample();
        let path = write_atomic(dir.path(), &m).unwrap();
        assert_eq!(path.file_name().unwrap(), "polymarket_meta_99_7.json");
        assert_eq!(read(&path).unwrap(), m);
        assert_eq!(load_dir(dir.path()), vec![m]);
    }

    #[test]
    fn no_temp_file_is_left_behind_and_garbage_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        write_atomic(dir.path(), &sample()).unwrap();
        fs::write(dir.path().join("polymarket_meta_1_1.json"), "not json").unwrap();
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(!names.iter().any(|n| n.ends_with(".tmp")), "{names:?}");
        assert_eq!(load_dir(dir.path()).len(), 1);
    }

    #[test]
    fn run_identity_matches_the_capture_header_convention() {
        let m = sample();
        assert_eq!(m.run_id(), RunId { pid: 7, wall_ns_at_mono0: 99 });
    }
}
