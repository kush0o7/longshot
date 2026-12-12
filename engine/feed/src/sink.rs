use bytes::Bytes;
use longshot_common::{
    clock::Clock,
    record::{Kind, Record},
    stats::Stats,
};
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc,
};
use std::time::Duration;
use tokio::sync::mpsc::{self, error::TrySendError};

/// The network task's only way to hand records to the disk writer.
///
/// The channel is bounded. `offer` NEVER waits: if the writer is behind, the
/// record is dropped and counted. The sequence number is assigned *before*
/// the send, so every drop leaves a visible hole in `seq` on disk.
#[derive(Clone)]
pub struct Sink {
    tx: mpsc::Sender<Record>,
    stats: Arc<Stats>,
    seq: Arc<AtomicU64>,
}

impl Sink {
    pub fn new(tx: mpsc::Sender<Record>, stats: Arc<Stats>) -> Self {
        Self { tx, stats, seq: Arc::new(AtomicU64::new(1)) }
    }

    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Relaxed)
    }

    /// Non-blocking. Returns false if the record was dropped.
    pub fn offer(&self, rec: Record) -> bool {
        self.stats.queued.fetch_add(1, Relaxed);
        match self.tx.try_send(rec) {
            Ok(()) => true,
            Err(TrySendError::Full(_) | TrySendError::Closed(_)) => {
                self.stats.queued.fetch_sub(1, Relaxed);
                self.stats.dropped.fetch_add(1, Relaxed);
                false
            }
        }
    }

    /// For control records (connect/disconnect). These are rare and explain
    /// gaps, so if the queue is full we wait up to 1 s for room before
    /// giving up and counting a drop.
    pub async fn offer_ctl(&self, rec: Record) -> bool {
        self.stats.queued.fetch_add(1, Relaxed);
        match tokio::time::timeout(Duration::from_secs(1), self.tx.send(rec)).await {
            Ok(Ok(())) => true,
            _ => {
                self.stats.queued.fetch_sub(1, Relaxed);
                self.stats.dropped.fetch_add(1, Relaxed);
                false
            }
        }
    }

    /// Build and send a control record whose payload is a small JSON object.
    pub async fn ctl(&self, clock: &Clock, conn_id: u32, event: &str, mut fields: serde_json::Value) {
        if let Some(obj) = fields.as_object_mut() {
            obj.insert("event".into(), event.into());
        }
        let payload = serde_json::to_vec(&fields).unwrap_or_else(|_| b"{\"event\":\"ctl_encode_error\"}".to_vec());
        let (mono_ns, wall_ns) = clock.stamp();
        let rec = Record {
            conn_id,
            seq: self.next_seq(),
            mono_ns,
            wall_ns,
            kind: Kind::Ctl,
            binary: false,
            payload: Bytes::from(payload),
        };
        self.offer_ctl(rec).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(seq: u64) -> Record {
        Record { conn_id: 1, seq, mono_ns: 0, wall_ns: 0, kind: Kind::Msg, binary: false, payload: Bytes::new() }
    }

    #[test]
    fn full_channel_drops_and_counts_without_blocking() {
        let (tx, mut rx) = mpsc::channel(2);
        let stats = Arc::new(Stats::default());
        let sink = Sink::new(tx, stats.clone());
        assert!(sink.offer(rec(1)));
        assert!(sink.offer(rec(2)));
        assert!(!sink.offer(rec(3)));
        assert!(!sink.offer(rec(4)));
        let s = stats.snapshot();
        assert_eq!((s.dropped, s.queued), (2, 2));
        // Draining makes room again, and the survivors are the oldest two, in order.
        assert_eq!(rx.try_recv().unwrap().seq, 1);
        assert!(sink.offer(rec(5)));
        assert_eq!(rx.try_recv().unwrap().seq, 2);
        assert_eq!(rx.try_recv().unwrap().seq, 5);
    }

    #[test]
    fn closed_channel_counts_as_drop() {
        let (tx, rx) = mpsc::channel(2);
        drop(rx);
        let stats = Arc::new(Stats::default());
        let sink = Sink::new(tx, stats.clone());
        assert!(!sink.offer(rec(1)));
        assert_eq!(stats.snapshot().dropped, 1);
        assert_eq!(stats.snapshot().queued, 0);
    }

    #[test]
    fn sequence_numbers_are_dense_and_start_at_one() {
        let (tx, _rx) = mpsc::channel(1);
        let sink = Sink::new(tx, Arc::new(Stats::default()));
        assert_eq!((sink.next_seq(), sink.next_seq(), sink.clone().next_seq()), (1, 2, 3));
    }
}
