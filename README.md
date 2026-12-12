# Longshot

Two parts:

1. **`engine/`** (Rust): a low-latency market-data engine. It streams venue order books, normalizes them, and records everything for deterministic replay. *Day 1: raw Polymarket capture only.*
2. **`research/`** (Python): a statistical test of whether low-priced ("longshot") Kalshi contracts are overpriced, using only pre-outcome prices, net of fees. *Not started.*

`data/` holds captures (gitignored).

## Run the recorder

Requires Rust (`rustup`, stable). On Linux you also need OpenSSL headers (`libssl-dev`).

```sh
cd engine
cargo test                                   # unit, replay and mock-server tests
cargo run --release -p longshot-recorder -- --data-dir ../data
```

With no flags it looks up the top 100 tradable Polymarket markets by 24h volume (about 200 tokens), subscribes, and records until **Ctrl+C**. Every 10 s it prints messages, msg/s, bytes/s, reconnects, queue depth and dropped count. On exit it flushes, closes the files and prints a summary.

| Flag | Default | Meaning |
|---|---|---|
| `--data-dir` | `data` | where captures go (relative to where you run it) |
| `--top-markets` | `100` | how many markets to subscribe to |
| `--tokens a,b,c` | | skip discovery; subscribe to these token IDs |
| `--channel-capacity` | `65536` | bound on the network→disk queue |
| `--duration-secs` | none | stop by itself (useful for timed tests) |
| `RUST_LOG=debug` | `info` | log verbosity |

### Check a capture

```sh
cargo run --release -p longshot-recorder -- verify ../data
```

`verify` prints a report and ends with `RESULT: OK` (exit 0) or `RESULT: PROBLEMS FOUND` (exit 2) plus one `PROBLEM:` line per failure. It fails on **any** of:

- a dropped record (a hole in `seq`; write errors show up the same way), or a torn last line;
- records out of order, or the monotonic clock going backwards;
- a silence longer than 15 s that has no logged disconnect inside it;
- a connection that received data without a fresh book snapshot for **every** asset it subscribed to (the snapshot may be one JSON array of books or single book objects), or a `price_change` arriving before its asset's book. A connection that subscribed but died before any data, and was followed by another, is reported as "aborted" and is not a failure; the last connection of a run must always have a full snapshot;
- a run that ended while disconnected, or a capture with no data at all.

`record` applies the same bar to itself at exit: any dropped record or write error prints `RESULT: PROBLEMS FOUND` and exits 2.

Runs are identified by `(pid, wall_ns_at_mono0)` from the file header, so hourly rotation (or a writer reopen) in the middle of a run does not hide anything at the file boundary.

### The 10-minute acceptance test

1. Start the recorder as above, and leave it running.
2. At about minute 3, turn wifi **off** for about 45 s, then back **on**.
3. At minute 10 press Ctrl+C, then run `verify`.

**What a correct run looks like.** The numbers below are ranges, not exact values:

- **Log, first line after wifi goes off:** either `disconnected ... ping send failed ...` (common on macOS, the OS refuses the write) or `disconnected ... watchdog: no frames for 30s`. Both are fine. After that you will see one `connect failed` line per retry, with growing waits (about 1 s, 2 s, 4 s, 8 s, up to 30 s).
- **`connection events`: about 3-5 in total.** That is 1 lost connection plus 2-4 failed connect attempts. Every failed retry while wifi is off logs `connect_failed`, so this is *not* "1".
- **`silences > 15s`: 1, and it must say "explained by a logged disconnect".** Its length is roughly the outage plus the wait for the next retry plus the time wifi takes to rejoin: expect about **50-65 s** for a 45 s outage. It is not outage + 30 s: the watchdog runs *during* the outage, not after it.
- **Snapshot coverage:** two lines, both `200/200 (100%)` (or fewer assets if you changed `--top-markets`), and no `FAIL`.
- **Everything else:** 0 dropped, 0 out of order, `RESULT: OK`.

**Pass criteria** (all must hold):

1. Every silence > 15 s is explained by a logged disconnect.
2. Every reconnect is followed by a fresh snapshot covering all subscribed assets.
3. 0 drops, 0 write errors, 0 out of order.
4. `RESULT: OK`.

### Status of the acceptance runs

- **Wifi-toggle run: passed** (Level 1 won): 4 connection events (1 watchdog + 3 DNS connect failures), one explained silence of 44.9 s, 200/200 fresh snapshots on both connections, 0 drops, 0 write errors.
- **10-minute endurance run (no wifi toggle): still outstanding.** It will be done later; until then the long-run behaviour (hour rotation, memory, sustained throughput) is only covered by tests and 25-35 s smoke runs.

### Old captures

Captures written by an older recorder version (before `subscribed` stored the asset list) fail `verify` on purpose. Move them aside (move, not delete; `data_old/` is gitignored):

```sh
mkdir -p data_old && mv data/polymarket_* data_old/
```

## Capture format

`data/polymarket_YYYYMMDD_HH.ndjson` (UTC hour). One JSON object per line. The first line of every file is a header:

```json
{"v":1,"kind":"hdr","wall_ns_at_mono0":1797062460000000000,"pid":4242}
{"v":1,"conn":1,"seq":4,"mono_ns":1150000000,"wall_ns":1797062461150000000,"kind":"msg","enc":"utf8","payload":"[{\"market\":\"0x…\", …}]"}
```

| Field | Meaning |
|---|---|
| `conn` | connection id; increments on every (re)connect attempt |
| `seq` | local sequence number, assigned on receipt **before** the queue. A missing number means that record was dropped |
| `mono_ns` | monotonic nanoseconds since process start (never goes backwards). Add the header's `wall_ns_at_mono0` to get wall time |
| `wall_ns` | wall-clock nanoseconds since the Unix epoch, read at the same instant |
| `kind` | `msg` (venue frame), `pong` (heartbeat reply), `ctl` (our own events: `connecting`, `connected`, `subscribed` with the full asset list, `disconnect`, `connect_failed`, `gap_closed`, `shutdown`) |
| `payload` | the venue's frame, byte for byte. `enc:"b64"` means a binary frame (read back with `binary: true`) |

Payloads are never parsed during capture. Note that the venue's opening snapshot arrives as a JSON **array** of books, while its later frames are single objects; any parser must accept both.

## Level 2: order books

The book is exact bookkeeping, not prediction. It replays the capture and keeps one book per outcome token.

```sh
cd engine
# 1. grade the book against the venue's own statements (exit 0 = nothing unexplained)
cargo run --release -p longshot-recorder -- answer-key ../data
# 2. look at one market (token id, or any part of the question; needs the polymarket_meta_*.json next to the capture)
cargo run --release -p longshot-recorder -- book ../data --asset "Will Gamba" --depth 5
# 3. book-only micro-benchmark (read the BOOK ONLY banner before quoting any number)
cargo run --release -p longshot-book --example bench_book -- ../data
# 4. parser race set-up (only the serde_json reference is entered so far)
cargo run --release -p longshot-book --example parser_race -- ../data
```

**Run labels.** Every `record` run writes `polymarket_meta_<wall_ns_at_mono0>_<pid>.json` next to the capture: question, condition id, outcome name, end date, tick size, active/closed per token, plus the raw Gamma pages byte-for-byte. `verify` warns (does not fail) when a run has no label file.

**Book design** (`engine/book`, no I/O and no locks):

- Index = `price / tick - 1` into a fixed array per side (99 slots for 0.01 ticks, 999 for 0.001, up to 9,999 for 0.0001). A `u64` bitmap marks non-empty levels; when the best level empties, the next best comes from `leading_zeros` / `trailing_zeros`.
- Prices are integers in units of 0.0001; sizes are integers in units of 0.000001 share (the venue's own precision; the largest real size seen, 3.1e7 shares, uses 3.1e13 of u64's 1.8e19). Decimal strings are parsed exactly; a value that would need rounding is refused, never rounded.
- Asset ids (77 digits) are interned to small integers once at subscribe time. Updates allocate nothing. A tick change allocates (rare, structural).
- `price_change` size is the NEW TOTAL at that level (0 removes it), not a delta. `BUY` updates bids, `SELL` asks.
- The book never depends on input order. (The real venue sends bids low-to-high and asks high-to-low, so the best price is last in each list; a test proves this on a real 200-book snapshot.)
- Safety rules, each with a test: off-grid or out-of-range price -> rejected and counted; `tick_size_change` -> that book is cleared and "not ready" until a fresh snapshot (old levels are never rescaled); after any reconnect every book is not ready until its own snapshot; an update for a not-ready book is counted and not applied; a snapshot containing a refused level leaves the book not ready.
- A property test checks the fast book against a simple `BTreeMap` book over 900,000 random operations; mutation checks confirmed it catches a wrong best-price rule and a bitmap word-boundary bug.

**What the answer key says about the real capture** (one session, 200 markets, 2 connections, about 46k updates): all 80 mid-stream snapshots matched our book exactly; the venue's `best_bid`/`best_ask` agreed with ours 99.37% of the time at once, and every one of the other 0.63% (288) matched our own book 1 to 3 messages later, within about 1 ms. So the venue's summary fields sometimes run slightly ahead of its own level stream; our levels were right. An empty side is written by the venue as best bid `0` / best ask `1`; the grader counts every time it relied on that (986). No tick-size changes occurred in this capture, so that rule is covered by tests only, not by real data.

**Preview benchmark, BOOK ONLY, NOT END-TO-END** (Apple M1 MacBook Air, macOS 14.5, release build, not pinned, other apps running): median about 5 ns per update, p99 about 7 ns (means over 256-update windows; the clock only resolves 41 ns, so single updates cannot be timed individually). Windows containing snapshots cost more (p50 9 ns, p99 about 650 ns per event). For scale, JSON decode with plain serde_json costs about 0.8 us per frame, roughly 150x the book. That gap is Level 3's target.

## Design notes

- **Two tasks, one bounded channel.** The network task never waits on the disk. If the queue is full the record is dropped and counted (and shows as a `seq` hole). Memory use is bounded by `--channel-capacity`.
- **Crash safety.** The writer flushes to the OS whenever the queue runs dry, or after 200 records / 250 ms, so a crash loses at most that much. It calls `fsync` about once a second, so a power loss loses about a second.
- **Heartbeat.** The client sends `PING` every 10 s, and the venue answers `PONG`.
- **Dead-link detection.** If no frame (data or PONG) arrives for 30 s the connection is dropped and re-established. Without this, a silent link (wifi off) would go unnoticed for minutes.
- **Reconnect.** Exponential backoff with jitter, 1 s up to 30 s, reset once data flows. Every reconnect resubscribes, and the venue then sends fresh book snapshots.
- **What "no gaps" can and cannot mean.** Polymarket frames carry no sequence number, so messages lost *at the venue* cannot be detected. What is verified is that every local silence is bracketed by a logged disconnect and that nothing was dropped locally.
- **Clocks.** On macOS the monotonic clock pauses while the laptop sleeps, so after a sleep `wall_ns - mono_ns` drifts. This is expected, and it is the evidence you want.

## Layout

```
engine/common     record format, clocks, backoff, stats, run metadata, replay reader/analysis
engine/feed       Polymarket session, market discovery, bounded-channel sink
engine/book       exact order books, decoder, fair parser-race harness (Level 3 setup)
engine/recorder   disk writer, reporter, CLI (record / verify / answer-key / book)
research/         Python (empty)
data/             captures (gitignored)
```

## Venue notes

- **Polymarket:** public, no key. WS `wss://ws-subscriptions-clob.polymarket.com/ws/market`. Market list from `https://gamma-api.polymarket.com/markets`.
- **Kalshi:** the WebSocket needs an API key even for public data (unauthenticated upgrade returns HTTP 401). Keys will come from `.env`, which is gitignored. Not built yet.
