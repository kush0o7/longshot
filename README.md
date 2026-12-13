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
- **10-minute endurance run (no wifi toggle): passed, asterisk cleared** (2026-12-12): 600.0 s, 344,494 data frames (574/s, 351 KB/s, 211 MB of payload, 278 MB on disk), 59 PONGs, **0 reconnects, 0 dropped, 0 write errors, queue empty at exit**; `verify`: `RESULT: OK`, 1 run, 0 silences over 15 s, 0 out of order, snapshot coverage 200/200. What it does *not* cover: the run did not cross an hour boundary, so hourly file rotation under load is still covered by tests only, and memory use was not measured.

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
# 4. parser race: serde_json vs simd-json vs sonic-rs (refuses to time any parser that disagrees with serde_json)
cargo run --release -p longshot-book --example parser_race -- ../data
```

**Run labels.** Every `record` run writes `polymarket_meta_<wall_ns_at_mono0>_<pid>.json` next to the capture: question, condition id, outcome name, end date, tick size, active/closed per token, plus the raw Gamma pages byte-for-byte. `verify` warns (does not fail) when a run has no label file.

**Book design** (`engine/book`, no I/O and no locks):

- Index = `price / tick - 1` into a fixed array per side (99 slots for 0.01 ticks, 999 for 0.001, up to 9,999 for 0.0001). A `u64` bitmap marks non-empty levels; when the best level empties, the next best comes from `leading_zeros` / `trailing_zeros`.
- Prices are integers in units of 0.0001; sizes are integers in units of 0.000001 share (the venue's own precision; the largest real size seen, 3.1e7 shares, uses 3.1e13 of u64's 1.8e19). Decimal strings are parsed exactly; a value that would need rounding is refused, never rounded.
- Asset ids (77 digits) are interned to small integers once at subscribe time. Updates allocate nothing. A tick change allocates (rare, structural).
- `price_change` size is the NEW TOTAL at that level (0 removes it), not a delta. `BUY` updates bids, `SELL` asks.
- The book never depends on input order. (The real venue sends bids low-to-high and asks high-to-low, so the best price is last in each list; a test proves this on a real 200-book snapshot.)
- Safety rules, each with a test: off-grid or out-of-range price -> rejected, counted, and the book goes dark (not ready, levels emptied) until its next fresh snapshot, because a silently stale level is worse than a dark book (it could leak into research); an unreadable price/size/side on the wire does the same to that book only; `tick_size_change` -> that book is cleared and "not ready" until a fresh snapshot (old levels are never rescaled); after any reconnect every book is not ready until its own snapshot; an update for a not-ready book is counted and not applied; a snapshot containing a refused level leaves the book not ready.
- A property test checks the fast book against a simple `BTreeMap` book over 900,000 random operations; mutation checks confirmed it catches a wrong best-price rule and a bitmap word-boundary bug.

**What the answer key says about the real capture** (one session, 200 markets, 2 connections, about 46k updates): all 80 mid-stream snapshots matched our book exactly; the venue's `best_bid`/`best_ask` agreed with ours 99.37% of the time at once, and every one of the other 0.63% (288) matched our own book 1 to 3 messages later, within about 1 ms. So the venue's summary fields sometimes run slightly ahead of its own level stream; our levels were right. **How much weight this carries:** the "resolved 1-3 messages later" part is a *lenient* check (it allows our book up to 5 messages to catch up to the venue's claim, so it cannot catch a book that is wrong only briefly). The primary proof is the 80/80 exact snapshot match: a full, level-for-level comparison of our book against a venue snapshot taken in the middle of the stream. An empty side is written by the venue as best bid `0` / best ask `1`; the grader counts every time it relied on that (986). No tick-size changes occurred in this capture, so that rule is covered by tests only, not by real data.

**Preview benchmark, BOOK ONLY, NOT END-TO-END** (Apple M1 MacBook Air, macOS 14.5, release build, not pinned, other apps running): median about 5 ns per update, p99 about 7 ns (means over 256-update windows; the clock only resolves 41 ns, so single updates cannot be timed individually). Windows containing snapshots cost more (p50 9 ns, p99 about 650 ns per event). For scale, JSON decode with plain serde_json costs about 0.8 us per frame, roughly 150x the book. That gap is Level 3's target.

## Level 3: the speed run

**Plain words.** We measure how long *our own code* takes from "a frame arrived" to "the order book is updated", and we keep the network's delay in a separate box so the two are never mixed. Every faster reader had to prove it produces *exactly* the same books as the slow, trusted one on all 22,991 real frames before its speed counted.

```sh
cd engine
cargo run --release -p longshot-book --example parser_race    -- ../data   # 3 parsers, oracle first
cargo run --release -p longshot-book --example fast_check     -- ../data   # fast readers vs reference, every frame
cargo run --release -p longshot-book --example reader_bench   -- ../data   # parse + book update, 4 readers
cargo run --release -p longshot-book --example latency        -- ../data 5 1   # 5 runs, real-time pacing
cargo run --release -p longshot-book --example handoff        -- ../data   # where the pipeline's extra time goes
cargo test -p longshot-book --test alloc_alarm                              # fails if the hot path allocates
cargo run --release -p longshot-recorder -- network ../data                 # network delay, kept apart
```

**Machine and conditions (all numbers below):** Apple M1 MacBook Air (`MacBookAir10,1`), macOS 14.5, 8 cores, fanless, release build, **no core pinning**, other apps open. A fanless laptop can slow down when hot, and macOS can move our threads between fast and slow cores, so run-to-run noise is real; spreads are shown. The clock ticks every ~41 ns and one clock read costs ~43 ns, so single sub-100 ns events cannot be timed; per-frame figures include one stopwatch's cost. Corpus: one real capture, 22,991 frames over 110 s (22,869 `price_change`, 122 snapshots, 2 of them the huge 100-book opening arrays), 200 markets.

**1. Parser race** (typed decode only, `price_change` frames, p50 / p99 / p99.9): serde_json 708 / 792 / 834 ns; simd-json 1000 / 1167 / 1292 ns; **sonic-rs 583 / 625 / 667 ns**. All three matched serde_json on all 22,991 frames (the disqualification rule). simd-json is slower than serde_json on these small frames. Book snapshots (only 82 in the corpus, so thin): p50 6.7 us serde_json, 4.3 us simd-json, 4.5 us sonic-rs.

**2. Pipeline** (`engine/book/src/pipeline.rs`): network task -> bounded `rtrb` ring -> one book-owner thread, no locks. A full ring never waits: the frame is dropped, **counted**, and every book named in it goes *not ready* until its next snapshot (if the books cannot be identified, all go dark). Tests cover that rule, the "owner learns of a drop before any later frame" ordering, and a deadlock we found and fixed (a full notice lane with an idle owner stalled the feeder; regression test, verified to fail without the fix).

**3. Allocation alarm** (`tests/alloc_alarm.rs`, counting global allocator): the first run **failed with 2.09 allocations per frame**. Where they came from: every `price_change` built two small lists (the message list and the change list), every snapshot built ~10 growing lists, and pooled buffers (2 KiB) were too small for a 3 KB snapshot and grew each time the pool rotated. The ring and buffer recycling were already at 0. Fix: an allocation-free reader that writes down *where* in the raw bytes each price/size/id sits in reusable notepads (spans), and 16 KiB pooled buffers. **Steady state is now 0 allocations over 2,025 frames x 5 passes.** Not covered: the huge opening multi-book snapshot (hundreds of KB) grows a buffer once, by design.

**4. Reader speed** (`reader_bench`; parse **and** book update; mean per `price_change` frame, 11 interleaved passes, median): serde_json 830 ns; sonic-rs 684 ns; allocation-free general reader 629 ns; **allocation-free + `price_change` stencil 414 ns (1.65x faster than sonic-rs)**. Over all frames 854 -> 600 ns (1.42x); snapshots, still read by the general reader, dominate the rest. The stencil is a strict byte-pattern reader for the one rigid shape that is 99.5% of traffic; anything off-pattern (a space, an escape, a null, an unknown or duplicate key, non-ASCII, a wrong event type) is declined, counted, and read by the general reader, so the answer never depends on the stencil being clever. My first stencil (a byte-at-a-time check) gained only 5%; checking 8 bytes at a time made it 1.65x, which is why we measure. On the whole capture: 22,869 of 22,869 `price_change` frames used the stencil, 0 declined, 0 fallbacks, books identical to serde_json after every frame. Tests: reordered keys, malformed/fuzzed frames (8,000 mutations), all 24 key orders, three-way agreement (reference / stencil / no stencil); deliberate mutations of the stencil were caught.

**5. Our code, frame received -> book updated** (`latency`, real-time pacing, 5 runs, spread shown):

| Mode | p50 | p99 | p99.9 | max |
|---|---|---|---|---|
| Inline (one thread, no queue) | **417 ns** (all 5 runs) | 542-1,709 ns | 7.5-7.9 us | ~2 ms (the opening snapshot's parse) |
| Pipeline (ring + owner thread, spinning) | 1.04-1.75 us | 0.13-2.4 ms | 6.5-9.4 ms | 13-29 ms |

The pipeline's tail is **not stable** on this laptop: an earlier session (before the stencil) measured p99 21-223 us, p99.9 2.1-3.5 ms, max 4-13 ms, and a still earlier one showed 40-167 ms stalls while the disk was full. I do not know the cause. What the data does say: slow frames (> 5 ms) are not near PONG/heartbeat moments (0-3 of 31-82), a minority sit within 100 ms after a snapshot (25-73), and the rest are spread through the run. Setting the owner (and feeder) thread to macOS's user-interactive class did not give a clear improvement (p50 1.25-1.33 us, max 2.5-7.8 ms, 3 runs each), so "macOS scheduling" is a hypothesis, not a finding.

*Where the pipeline's extra time goes* (`handoff`, 8,000 ordinary frames, 7 runs): one clock read 43 ns; the work itself 633 ns/frame measured without per-frame stopwatches (before the stencil); hand-off through the ring on its own **167 ns** (p50); the whole pipeline at 20 us spacing 750-790 ns. At the *real* spacing (~5 ms between frames) the same pipeline reads 1.4 us: the extra ~650 ns is the cores going cold during idle gaps, not the ring.

*Spin vs sleep* (3 real-time runs each): spinning owner p50 1.6-2.0 us, p99 60-88 us, p99.9 2.1-2.3 ms, using ~100% of one core. Spin-then-sleep owner (sleep after 50 us idle): p50 18-20 us, p99 187-365 us, p99.9 5.8-6.7 ms, using ~5% of a core (16 s CPU in 330 s). **Spin wins on delay by ~10x; sleep wins on CPU and heat by ~20x.** On this fanless Air I would spin during a measured session and use the sleeping mode for long unattended recording. Pure spin stays the default.

**6. Where the time goes** (samply, 15 s replay loop, symbols resolved with `atos`; hot path only, before the stencil): reading the JSON text ~73%, turning price/size text into integers and updating the book ~8%, hashing the 77-digit asset id for the lookup ~4%, the UTF-8 validity check ~4%, loop and everything else ~11%. After the stencil: replay throughput 18.1 M -> 24.5 M frames in 15 s; what remains is mostly the two huge opening snapshots plus hashing (5%) and UTF-8 (5%).

**7. Network delay (NOT included above)** (`longshot-recorder network ../data`, from the 10-minute endurance capture, which has `ping_sent` records): PING -> PONG round trip, measured with our own clock at both ends (59 samples, one every 10 s): **minimum 135.5 ms, median 139 ms; 51 of 59 under 300 ms (max 261 ms)**. But 8 of 59 were slow: 328 ms, 632 ms, 955 ms, 2.3 s, 2.4 s, 3.4 s, **4.0 s and 5.1 s**. Those slow PONGs coincide with stretches where the venue's own timestamps also fall seconds behind our wall clock (76 of the 599 seconds had a median lag over 1 s), so data and heartbeat were both late together. That points to a delay somewhere between the venue and our reader (the wifi, the internet path, or the venue buffering), but I cannot yet tell it apart from our own network task being starved: both would stamp frames late. The venue-timestamp hint is **rough**: our clock vs theirs has an unknown offset (median 30 ms, p95 2.8 s; no negative values, so no offset evidence in this run). Scale: a normal round trip (~139 ms) is about 300,000 times our 417 ns of code; a multi-second stall is about ten million times. Network delay, not our code, is what any trading decision here would actually be waiting on.

**What these numbers do NOT prove:** they do not include the network, TLS, the socket read, or WebSocket framing: the "receive" stamp is taken when we hold the frame. Replay is of one capture (a quiet-ish evening, 200 markets); a volatile news burst arrives much faster and would queue. The pipeline latencies include the cost of a timer read at each end. Nothing here shows the code is fast under sustained load beyond 110 s, on a cool or a hot machine, or on another computer. One capture means one set of shapes; the stencil's 100% hit rate is for this venue's current format. "Allocation-free" is steady-state only.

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
engine/book       exact order books, decoders (reference, allocation-free, stencil), ring pipeline, parser race, benchmarks
engine/recorder   disk writer, reporter, CLI (record / verify / answer-key / markets / book / network)
research/         Python (empty)
data/             captures (gitignored)
```

## Venue notes

- **Polymarket:** public, no key. WS `wss://ws-subscriptions-clob.polymarket.com/ws/market`. Market list from `https://gamma-api.polymarket.com/markets`.
- **Kalshi:** the WebSocket needs an API key even for public data (unauthenticated upgrade returns HTTP 401). Keys will come from `.env`, which is gitignored. Not built yet.
