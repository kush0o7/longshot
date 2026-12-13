//! `longshot-recorder`
//!
//!   record  [--data-dir DIR] [--top-markets N] [--tokens a,b,c] [--channel-capacity N]
//!           [--duration-secs S] [--ws-url URL] [--gamma-url URL]
//!   verify  PATH            check a capture file or directory; exit 0 = OK, 2 = problems
//!   answer-key PATH         replay through the order books and grade them against the venue's own statements
//!   network PATH            network delay (PING->PONG round trips, venue-clock hint), separate from code speed
//!   markets PATH            the scoreboard: every market of the latest labelled run, numbered
//!   book    PATH --asset X [--depth N]   show one market's book (X = short number from `markets`, token id, or part of the question)
//!
//! With no subcommand, `record` is assumed.

use anyhow::{bail, Context, Result};
use longshot_common::{clock::Clock, meta::{self, RunMeta, TokenMeta}, stats};
use longshot_feed::{discovery, polymarket, sink::Sink};
use longshot_recorder::{answer_key, network, report, verify, viewer, writer};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

const GAMMA_URL: &str = "https://gamma-api.polymarket.com";
const PREFIX: &str = "polymarket";
/// A silence longer than this between frames must be explained by a logged
/// disconnect (heartbeat replies arrive about every 10 s).
const GAP_THRESHOLD: Duration = Duration::from_secs(15);

struct Args {
    data_dir: PathBuf,
    top_markets: usize,
    tokens: Option<Vec<String>>,
    capacity: usize,
    duration: Option<Duration>,
    ws_url: String,
    gamma_url: String,
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<Args> {
    let mut a = Args {
        data_dir: PathBuf::from("data"),
        top_markets: 100,
        tokens: None,
        capacity: 65_536,
        duration: None,
        ws_url: polymarket::DEFAULT_URL.to_string(),
        gamma_url: GAMMA_URL.to_string(),
    };
    while let Some(flag) = it.next() {
        let mut val = || it.next().with_context(|| format!("{flag} needs a value"));
        match flag.as_str() {
            "--data-dir" => a.data_dir = val()?.into(),
            "--top-markets" => a.top_markets = val()?.parse().context("--top-markets")?,
            "--tokens" => a.tokens = Some(val()?.split(',').filter(|s| !s.is_empty()).map(String::from).collect()),
            "--channel-capacity" => a.capacity = val()?.parse().context("--channel-capacity")?,
            "--duration-secs" => a.duration = Some(Duration::from_secs(val()?.parse().context("--duration-secs")?)),
            "--ws-url" => a.ws_url = val()?,
            "--gamma-url" => a.gamma_url = val()?,
            other => bail!("unknown argument {other}"),
        }
    }
    if a.capacity == 0 {
        bail!("--channel-capacity must be > 0");
    }
    Ok(a)
}

fn meta_for(
    clock: &Clock,
    source: &str,
    gamma_url: Option<String>,
    tokens: std::collections::BTreeMap<String, TokenMeta>,
    raw_gamma_pages: Vec<String>,
) -> RunMeta {
    RunMeta {
        v: meta::META_VERSION,
        pid: std::process::id(),
        wall_ns_at_mono0: clock.wall_at_origin_ns(),
        created_wall_ns: 0,
        source: source.to_string(),
        gamma_url,
        tokens,
        raw_gamma_pages,
    }
}

fn load_cap(path: &str) -> Result<longshot_common::replay::Capture> {
    longshot_common::replay::load(std::path::Path::new(path)).with_context(|| format!("reading {path}"))
}

fn markets_cmd(path: &str) -> Result<i32> {
    let p = std::path::Path::new(path);
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(std::path::Path::new(".")) };
    let metas = longshot_common::meta::load_dir(dir);
    match viewer::markets(&load_cap(path)?, &metas) {
        Ok(text) => {
            print!("{text}");
            Ok(0)
        }
        Err(msg) => {
            eprintln!("{msg}");
            Ok(1)
        }
    }
}

fn answer_key_cmd(path: &str) -> Result<i32> {
    let g = answer_key::grade(&load_cap(path)?);
    print!("{}", g.text);
    Ok(if g.report.mismatches() == 0 { 0 } else { 2 })
}

fn book_cmd(mut it: impl Iterator<Item = String>) -> Result<i32> {
    let path = it.next().context("usage: longshot-recorder book PATH --asset <token id or question text> [--depth N]")?;
    let (mut asset, mut depth) = (None, 5usize);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--asset" => asset = it.next(),
            "--depth" => depth = it.next().context("--depth needs a value")?.parse().context("--depth")?,
            other => bail!("unknown argument {other}"),
        }
    }
    let asset = asset.context("--asset is required")?;
    let p = std::path::Path::new(&path);
    let dir = if p.is_dir() { p } else { p.parent().unwrap_or(std::path::Path::new(".")) };
    let metas = longshot_common::meta::load_dir(dir);
    match viewer::render(&load_cap(&path)?, &metas, &asset, depth) {
        Ok(text) => {
            print!("{text}");
            Ok(0)
        }
        Err(msg) => {
            eprintln!("{msg}");
            Ok(1)
        }
    }
}

/// Print a verdict and return the process exit code (0 ok, 2 problems).
fn verify(path: &str) -> i32 {
    let v = verify::verify_path(std::path::Path::new(path), GAP_THRESHOLD);
    print!("{}", v.report);
    for w in &v.warnings {
        println!("WARNING: {w}");
    }
    finish(&v.problems)
}

fn finish(problems: &[String]) -> i32 {
    if problems.is_empty() {
        println!("RESULT: OK");
        0
    } else {
        for p in problems {
            println!("PROBLEM: {p}");
        }
        println!("RESULT: PROBLEMS FOUND");
        2
    }
}

async fn record(a: Args) -> Result<i32> {
    // The clock starts first: its wall-clock origin names this run on disk
    // (capture headers and the metadata file both carry it).
    let clock = Clock::new();
    let (assets, mut run_meta) = match a.tokens {
        Some(t) if !t.is_empty() => {
            let m = meta_for(&clock, "cli-tokens", None, t.iter().map(|id| (id.clone(), TokenMeta::default())).collect(), vec![]);
            (t, m)
        }
        _ => {
            let d = discovery::discover(&a.gamma_url, a.top_markets).await.context("market discovery")?;
            let m = meta_for(&clock, "gamma", Some(a.gamma_url.clone()), d.labels, d.raw_pages);
            (d.tokens, m)
        }
    };
    run_meta.created_wall_ns = longshot_common::clock::wall_now_ns();
    let meta_path = meta::write_atomic(&a.data_dir, &run_meta).context("writing run metadata")?;
    info!(file = %meta_path.display(), tokens = run_meta.tokens.len(), "saved run metadata");
    info!(tokens = assets.len(), dir = %a.data_dir.display(), "starting capture");

    let started = Instant::now();
    let stats = Arc::new(stats::Stats::default());
    let (tx, rx) = mpsc::channel(a.capacity);
    let sink = Sink::new(tx, stats.clone());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let wcfg = writer::WriterConfig::new(&a.data_dir, PREFIX, clock.wall_at_origin_ns());
    let writer_task = tokio::task::spawn_blocking({
        let stats = stats.clone();
        move || writer::run_blocking(rx, wcfg, stats)
    });
    let reporter = tokio::spawn(report::run(stats.clone(), Duration::from_secs(10), started, shutdown_rx.clone()));
    let mut feed = tokio::spawn(polymarket::run(
        polymarket::Config::new(a.ws_url, assets),
        sink, // moved: when the feed task ends, the channel closes and the writer drains
        clock,
        stats.clone(),
        shutdown_rx,
    ));

    let mut feed_done = false;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => info!("Ctrl+C: shutting down"),
        _ = async { match a.duration { Some(d) => tokio::time::sleep(d).await, None => std::future::pending().await } } => {
            info!("--duration-secs reached: shutting down");
        }
        r = &mut feed => { feed_done = true; warn!(?r, "feed task ended unexpectedly"); }
    }
    let _ = shutdown_tx.send(true);
    if !feed_done {
        match tokio::time::timeout(Duration::from_secs(10), feed).await {
            Ok(_) => {}
            Err(_) => warn!("feed task did not stop within 10s"),
        }
    }
    let _ = reporter.await;
    let summary = writer_task.await.context("writer thread panicked")?;

    println!("{}", stats::summary(&stats.snapshot(), started.elapsed(), summary.files.len()));
    for f in &summary.files {
        println!("  {}", f.display());
    }
    // Same bar as `verify`: any drop or write error means the capture has holes.
    let snap = stats.snapshot();
    let mut problems = Vec::new();
    if snap.dropped > 0 {
        problems.push(format!("{} record(s) dropped because the queue was full", snap.dropped));
    }
    if snap.write_errors > 0 || summary.errors > 0 {
        problems.push(format!("{} write error(s)", snap.write_errors.max(summary.errors)));
    }
    Ok(finish(&problems))
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    let mut args = std::env::args().skip(1).peekable();
    let code = match args.peek().map(String::as_str) {
        Some("verify") => {
            args.next();
            let path = args.next().context("usage: longshot-recorder verify PATH")?;
            verify(&path)
        }
        Some("answer-key") => {
            args.next();
            answer_key_cmd(&args.next().context("usage: longshot-recorder answer-key PATH")?)?
        }
        Some("network") => {
            args.next();
            print!("{}", network::render(&load_cap(&args.next().context("usage: longshot-recorder network PATH")?)?));
            0
        }
        Some("markets") => {
            args.next();
            markets_cmd(&args.next().context("usage: longshot-recorder markets PATH")?)?
        }
        Some("book") => {
            args.next();
            book_cmd(args)?
        }
        Some("record") => {
            args.next();
            record(parse_args(args)?).await?
        }
        _ => record(parse_args(args)?).await?,
    };
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}
