//! Polymarket public CLOB market channel.
//!
//! * `wss://ws-subscriptions-clob.polymarket.com/ws/market`, no auth.
//! * Subscribe with `{"assets_ids":[...],"type":"market"}`.
//! * App-level heartbeat: send the text frame `PING` every 10 s; the server
//!   answers with the text frame `PONG` (not JSON!).
//!
//! Frames are captured as raw bytes and handed to the writer untouched. Nothing
//! here parses venue JSON, so a venue format change cannot lose data.
//!
//! A silent TCP connection (wifi off, NAT timeout) is not noticed by the OS
//! for minutes, so a watchdog drops the connection if *no* frame (data or
//! PONG) arrives for `watchdog`. Heartbeat replies make the venue provably
//! chatty, so 30 s of silence means the link is dead.

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use longshot_common::{
    backoff::Backoff,
    clock::Clock,
    record::{Kind, Record},
    stats::Stats,
};
use serde_json::json;
use std::sync::{atomic::Ordering::Relaxed, Arc};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::{interval_at, sleep_until, timeout, Instant, MissedTickBehavior};
use tokio_tungstenite::{connect_async, tungstenite::Message, WebSocketStream};
use tracing::{info, warn};

use crate::sink::Sink;

pub const DEFAULT_URL: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";

#[derive(Debug, Clone)]
pub struct Config {
    pub url: String,
    pub assets: Vec<String>,
    pub ping_interval: Duration,
    pub watchdog: Duration,
    pub connect_timeout: Duration,
    pub backoff_base: Duration,
    pub backoff_max: Duration,
}

impl Config {
    pub fn new(url: impl Into<String>, assets: Vec<String>) -> Self {
        Self {
            url: url.into(),
            assets,
            ping_interval: Duration::from_secs(10),
            watchdog: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(15),
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
        }
    }
}

pub fn subscribe_message(assets: &[String]) -> String {
    json!({ "assets_ids": assets, "type": "market" }).to_string()
}

enum End {
    Shutdown,
    Lost {
        reason: String,
        /// The WebSocket handshake had succeeded.
        connected: bool,
        /// At least one non-PONG frame arrived.
        got_data: bool,
        /// Monotonic ns of the last frame received (or of the failure).
        last_rx_mono: u64,
        up: Duration,
    },
}

/// Connect, stream, and reconnect until `shutdown` flips to true.
pub async fn run(cfg: Config, sink: Sink, clock: Clock, stats: Arc<Stats>, mut shutdown: watch::Receiver<bool>) {
    let mut backoff = Backoff::new(cfg.backoff_base, cfg.backoff_max);
    let mut conn_id: u32 = 0;
    let mut down_since: Option<u64> = None;

    while !*shutdown.borrow() {
        conn_id = conn_id.wrapping_add(1);
        sink.ctl(&clock, conn_id, "connecting", json!({ "url": cfg.url, "attempt": backoff.attempt() })).await;

        let started = Instant::now();
        let connect = tokio::select! {
            r = timeout(cfg.connect_timeout, connect_async(cfg.url.as_str())) => r,
            _ = shutdown.changed() => break,
        };
        let end = match connect {
            Ok(Ok((ws, _response))) => {
                info!(conn_id, "connected");
                sink.ctl(&clock, conn_id, "connected", json!({})).await;
                session(ws, &cfg, &sink, &clock, &stats, conn_id, down_since, &mut shutdown).await
            }
            Ok(Err(e)) => End::Lost {
                reason: format!("connect failed: {e}"),
                connected: false,
                got_data: false,
                last_rx_mono: clock.mono_ns(),
                up: started.elapsed(),
            },
            Err(_) => End::Lost {
                reason: format!("connect timeout after {:?}", cfg.connect_timeout),
                connected: false,
                got_data: false,
                last_rx_mono: clock.mono_ns(),
                up: started.elapsed(),
            },
        };

        let End::Lost { reason, connected, got_data, last_rx_mono, up } = end else { break };

        // The outage starts at the last frame we saw; failed retries keep the
        // original start so the reported gap covers the whole outage.
        if got_data || down_since.is_none() {
            down_since = Some(last_rx_mono);
        }
        if got_data {
            backoff.reset();
        }
        let delay = backoff.next_delay();
        stats.reconnects.fetch_add(1, Relaxed);
        warn!(conn_id, %reason, retry_in_ms = delay.as_millis() as u64, "disconnected");
        let event = if connected { "disconnect" } else { "connect_failed" };
        sink.ctl(
            &clock,
            conn_id,
            event,
            json!({
                "reason": reason,
                "up_ms": up.as_millis() as u64,
                "got_data": got_data,
                "retry_in_ms": delay.as_millis() as u64,
            }),
        )
        .await;

        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = shutdown.changed() => break,
        }
    }
    sink.ctl(&clock, conn_id, "shutdown", json!({})).await;
}

#[allow(clippy::too_many_arguments)]
async fn session<S>(
    ws: WebSocketStream<S>,
    cfg: &Config,
    sink: &Sink,
    clock: &Clock,
    stats: &Stats,
    conn_id: u32,
    mut down_since: Option<u64>,
    shutdown: &mut watch::Receiver<bool>,
) -> End
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let started = Instant::now();
    let (mut write, mut read) = ws.split();
    let mut got_data = false;
    let mut last_rx = Instant::now();
    let mut last_rx_mono = clock.mono_ns();

    macro_rules! lost {
        ($reason:expr) => {
            return End::Lost {
                reason: $reason,
                connected: true,
                got_data,
                last_rx_mono,
                up: started.elapsed(),
            }
        };
    }

    // Every (re)connection must resubscribe; the venue keeps no state for us.
    match timeout(Duration::from_secs(5), write.send(Message::text(subscribe_message(&cfg.assets)))).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => lost!(format!("subscribe send failed: {e}")),
        Err(_) => lost!("subscribe send timed out".to_string()),
    }
    // The full list goes on disk so `verify` can check that a fresh book
    // snapshot arrived for every one of these assets after each reconnect.
    sink.ctl(clock, conn_id, "subscribed", json!({ "assets": cfg.assets })).await;

    let mut ping = interval_at(Instant::now() + cfg.ping_interval, cfg.ping_interval);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                let _ = timeout(Duration::from_secs(2), write.send(Message::Close(None))).await;
                return End::Shutdown;
            }
            frame = read.next() => {
                // Timestamp first thing, before any other work.
                let (mono_ns, wall_ns) = clock.stamp();
                let msg = match frame {
                    None => lost!("stream ended without a close frame".to_string()),
                    Some(Err(e)) => lost!(format!("read error: {e}")),
                    Some(Ok(m)) => m,
                };
                last_rx = Instant::now();
                last_rx_mono = mono_ns;

                let (kind, binary, payload): (Kind, bool, Bytes) = match msg {
                    Message::Text(t) => {
                        let kind = if t.as_str() == "PONG" { Kind::Pong } else { Kind::Msg };
                        (kind, false, Bytes::from(t))
                    }
                    Message::Binary(b) => (Kind::Msg, true, b),
                    Message::Close(frame) => lost!(format!("close frame: {frame:?}")),
                    // WebSocket-level ping/pong: tungstenite answers pings itself.
                    Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => continue,
                };

                if kind == Kind::Pong {
                    stats.pongs.fetch_add(1, Relaxed);
                } else {
                    stats.msgs.fetch_add(1, Relaxed);
                    stats.bytes.fetch_add(payload.len() as u64, Relaxed);
                    if !got_data {
                        got_data = true;
                        if let Some(since) = down_since.take() {
                            let gap_ms = mono_ns.saturating_sub(since) / 1_000_000;
                            info!(conn_id, gap_ms, "gap closed: data flowing again");
                            sink.ctl(clock, conn_id, "gap_closed", json!({ "gap_ms": gap_ms })).await;
                        }
                    }
                }
                // Never waits: a full queue means drop + count.
                sink.offer(Record { conn_id, seq: sink.next_seq(), mono_ns, wall_ns, kind, binary, payload });
            }
            _ = ping.tick() => {
                // Stamp BEFORE the send so the PING->PONG round trip is measured from our side
                // of the wire; the `ping_sent` record lets `network` pair it with the next PONG.
                let (ping_mono_ns, _) = clock.stamp();
                match timeout(Duration::from_secs(5), write.send(Message::text("PING"))).await {
                    Ok(Ok(())) => {
                        sink.ctl(clock, conn_id, "ping_sent", json!({ "sent_mono_ns": ping_mono_ns })).await;
                    }
                    Ok(Err(e)) => lost!(format!("ping send failed: {e}")),
                    Err(_) => lost!("ping send timed out".to_string()),
                }
            }
            _ = sleep_until(last_rx + cfg.watchdog) => {
                lost!(format!("watchdog: no frames for {:?}", cfg.watchdog));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;
    use tokio_tungstenite::accept_async;

    fn test_cfg(addr: std::net::SocketAddr) -> Config {
        let mut c = Config::new(format!("ws://{addr}"), vec!["tokA".into(), "tokB".into()]);
        c.ping_interval = Duration::from_millis(40);
        c.watchdog = Duration::from_millis(400);
        c.connect_timeout = Duration::from_secs(2);
        c.backoff_base = Duration::from_millis(10);
        c.backoff_max = Duration::from_millis(40);
        c
    }

    struct Harness {
        rx: mpsc::Receiver<Record>,
        shutdown_tx: watch::Sender<bool>,
        stats: Arc<Stats>,
        task: tokio::task::JoinHandle<()>,
    }

    fn start(cfg: Config) -> Harness {
        let (tx, rx) = mpsc::channel(1024);
        let stats = Arc::new(Stats::default());
        let sink = Sink::new(tx, stats.clone());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let task = tokio::spawn(run(cfg, sink, Clock::new(), stats.clone(), shutdown_rx));
        Harness { rx, shutdown_tx, stats, task }
    }

    fn events(recs: &[Record]) -> Vec<String> {
        recs.iter()
            .filter(|r| r.kind == Kind::Ctl)
            .map(|r| {
                let v: Value = serde_json::from_slice(&r.payload).unwrap();
                v["event"].as_str().unwrap().to_string()
            })
            .collect()
    }

    async fn collect_until(h: &mut Harness, mut done: impl FnMut(&[Record]) -> bool) -> Vec<Record> {
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&got) {
            match tokio::time::timeout_at(deadline, h.rx.recv()).await {
                Ok(Some(r)) => got.push(r),
                _ => panic!("timed out; got events {:?}", events(&got)),
            }
        }
        got
    }

    #[tokio::test]
    async fn reconnects_and_resubscribes_after_an_abrupt_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (sub_tx, mut sub_rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            for n in 0..2 {
                let (sock, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(sock).await.unwrap();
                let first = ws.next().await.unwrap().unwrap();
                sub_tx.send(first.into_text().unwrap().to_string()).unwrap();
                // Frame shape the real venue uses: first an array, then objects.
                ws.send(Message::text(format!("[{{\"event_type\":\"book\",\"n\":{n}}}]"))).await.unwrap();
                ws.send(Message::text(format!("{{\"event_type\":\"price_change\",\"n\":{n}}}"))).await.unwrap();
                if n == 0 {
                    // Answer one heartbeat, then vanish without a close handshake.
                    while let Some(Ok(m)) = ws.next().await {
                        if m.is_text() && m.to_text().unwrap() == "PING" {
                            ws.send(Message::text("PONG")).await.unwrap();
                            break;
                        }
                    }
                    drop(ws);
                } else {
                    // Stay up, answering heartbeats, until the client leaves.
                    while let Some(Ok(m)) = ws.next().await {
                        if m.is_text() && m.to_text().unwrap() == "PING" {
                            let _ = ws.send(Message::text("PONG")).await;
                        }
                    }
                }
            }
        });

        let mut h = start(test_cfg(addr));
        let recs = collect_until(&mut h, |r| events(r).iter().any(|e| e == "gap_closed")).await;
        // Let one more frame through on connection 2, then shut down cleanly.
        h.shutdown_tx.send(true).unwrap();
        h.task.await.unwrap();
        let mut recs = recs;
        while let Ok(r) = h.rx.try_recv() {
            recs.push(r);
        }

        // Both connections subscribed with the same asset list.
        let (s1, s2) = (sub_rx.recv().await.unwrap(), sub_rx.recv().await.unwrap());
        assert_eq!(s1, s2);
        let v: Value = serde_json::from_str(&s1).unwrap();
        assert_eq!(v, json!({"assets_ids": ["tokA", "tokB"], "type": "market"}));

        // Raw frames preserved exactly, tagged by connection.
        let msgs: Vec<_> = recs.iter().filter(|r| r.kind == Kind::Msg).collect();
        assert_eq!(&msgs[0].payload[..], br#"[{"event_type":"book","n":0}]"#);
        assert_eq!(msgs[0].conn_id, 1);
        assert!(msgs.iter().any(|r| r.conn_id == 2));
        assert!(recs.iter().any(|r| r.kind == Kind::Pong), "heartbeat reply recorded");
        assert!(
            recs.iter().any(|r| r.kind == Kind::Ctl && String::from_utf8_lossy(&r.payload).contains("\"ping_sent\"") && String::from_utf8_lossy(&r.payload).contains("sent_mono_ns")),
            "each PING is logged with its send time so round trips can be measured"
        );

        // Each connection logged exactly which assets it subscribed to.
        let subs: Vec<Value> = recs
            .iter()
            .filter(|r| r.kind == Kind::Ctl)
            .filter_map(|r| serde_json::from_slice::<Value>(&r.payload).ok())
            .filter(|v| v["event"] == "subscribed")
            .collect();
        assert_eq!(subs.len(), 2);
        assert!(subs.iter().all(|v| v["assets"] == json!(["tokA", "tokB"])));

        // The outage is explained, in order.
        let ev = events(&recs);
        let pos = |name: &str| ev.iter().position(|e| e == name).unwrap_or_else(|| panic!("{name} missing in {ev:?}"));
        assert!(pos("disconnect") < pos("gap_closed"));
        assert_eq!(ev.last().unwrap(), "shutdown");
        assert_eq!(h.stats.snapshot().reconnects, 1);

        // No drops, dense sequence numbers.
        assert_eq!(h.stats.snapshot().dropped, 0);
        let seqs: Vec<u64> = recs.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn watchdog_kills_a_silent_connection() {
        // Models "wifi off": TCP stays open but nothing ever arrives again.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                let Ok((sock, _)) = listener.accept().await else { return };
                let mut ws = accept_async(sock).await.unwrap();
                let _ = ws.next().await; // read the subscribe, then say nothing
                held.push(ws); // keep the socket open
            }
        });

        let mut h = start(test_cfg(addr));
        let recs = collect_until(&mut h, |r| events(r).iter().filter(|e| *e == "disconnect").count() >= 2).await;
        h.shutdown_tx.send(true).unwrap();
        h.task.await.unwrap();

        let reasons: Vec<String> = recs
            .iter()
            .filter(|r| r.kind == Kind::Ctl)
            .filter_map(|r| serde_json::from_slice::<Value>(&r.payload).ok())
            .filter(|v| v["event"] == "disconnect")
            .map(|v| v["reason"].as_str().unwrap().to_string())
            .collect();
        assert!(reasons.iter().all(|r| r.starts_with("watchdog")), "{reasons:?}");
        assert!(h.stats.snapshot().reconnects >= 2);
    }

    #[tokio::test]
    async fn connect_failures_back_off_and_are_logged() {
        // Nothing listening: bind then drop to get a closed port.
        let addr = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let mut h = start(test_cfg(addr));
        let recs = collect_until(&mut h, |r| events(r).iter().filter(|e| *e == "connect_failed").count() >= 3).await;
        h.shutdown_tx.send(true).unwrap();
        h.task.await.unwrap();
        // conn ids advance per attempt; gap analysis would flag nothing since no data ever flowed.
        let ids: Vec<u32> = recs.iter().filter(|r| r.kind == Kind::Ctl).map(|r| r.conn_id).collect();
        assert!(ids.windows(2).all(|w| w[0] <= w[1]));
    }
}
