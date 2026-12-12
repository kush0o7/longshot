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
engine/common     record format, clocks, backoff, stats, replay reader/analysis
engine/feed       Polymarket session, market discovery, bounded-channel sink
engine/recorder   disk writer, reporter, CLI (record / verify)
research/         Python (empty)
data/             captures (gitignored)
```

## Venue notes

- **Polymarket:** public, no key. WS `wss://ws-subscriptions-clob.polymarket.com/ws/market`. Market list from `https://gamma-api.polymarket.com/markets`.
- **Kalshi:** the WebSocket needs an API key even for public data (unauthenticated upgrade returns HTTP 401). Keys will come from `.env`, which is gitignored. Not built yet.
