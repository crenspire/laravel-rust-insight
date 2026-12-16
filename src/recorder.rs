//! Batches of entries held in memory until they're written.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use laravel::db::{self, Values};
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tracing::Instrument;

use crate::config::InsightConfig;
use crate::entry::{TABLE, types};

/// The target of the span Insight writes its entries in, which it never records.
pub(crate) const INTERNAL_TARGET: &str = "crenspire_insight";

/// Caps the entries one batch keeps, so a loop can't fill memory.
const MAX_ENTRIES_PER_BATCH: usize = 1000;
/// Caps the entries waiting to be written; the oldest are dropped first.
const MAX_READY: usize = 10_000;
/// How many rows one insert writes.
const INSERT_CHUNK: usize = 200;

/// The kind of work a batch belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Request,
    Command,
    Job,
    Schedule,
}

/// An entry recorded in memory.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    uuid: String,
    batch_id: String,
    kind: &'static str,
    family_hash: Option<String>,
    content: Map<String, Value>,
    tags: Vec<String>,
    at: Timestamp,
}

/// The entries of one request, job, command, or scheduled task.
#[derive(Debug)]
pub(crate) struct Batch {
    pub(crate) id: String,
    pub(crate) kind: Option<Kind>,
    skip: AtomicBool,
    done: AtomicBool,
    state: Mutex<BatchState>,
}

#[derive(Debug, Default)]
struct BatchState {
    entries: Vec<Pending>,
    dropped: usize,
    route: Option<String>,
    work: Map<String, Value>,
}

impl Batch {
    fn new(kind: Option<Kind>, skip: bool) -> Self {
        Self {
            id: laravel::str::uuid7().to_string(),
            kind,
            skip: AtomicBool::new(skip),
            done: AtomicBool::new(false),
            state: Mutex::default(),
        }
    }

    /// A batch whose entries are dropped, such as a tick's.
    pub(crate) fn skipped() -> Arc<Self> {
        Arc::new(Self::new(None, true))
    }

    /// Stops recording the batch, such as for a request to the dashboard.
    pub(crate) fn skip(&self) {
        self.skip.store(true, Ordering::Relaxed);
    }

    /// Whether entries recorded now are dropped.
    pub(crate) fn is_closed(&self) -> bool {
        self.skip.load(Ordering::Relaxed) || self.done.load(Ordering::Relaxed)
    }

    pub(crate) fn set_route(&self, route: String) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).route = Some(route);
    }

    /// Keeps the fields of the work's span, such as a job's name and queue.
    pub(crate) fn set_work(&self, work: Map<String, Value>) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).work = work;
    }

    /// The fields of the work's span.
    pub(crate) fn work(&self) -> Map<String, Value> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).work.clone()
    }
}

/// Holds the open batches' entries and the entries waiting to be written.
#[derive(Debug)]
pub(crate) struct Recorder {
    pub(crate) config: InsightConfig,
    ready: Mutex<Vec<Pending>>,
}

impl Recorder {
    pub(crate) fn new(config: InsightConfig) -> Self {
        Self {
            config,
            ready: Mutex::default(),
        }
    }

    /// Opens a batch for new work, which the sample may leave out.
    pub(crate) fn open(&self, kind: Kind) -> Arc<Batch> {
        Arc::new(Batch::new(Some(kind), !self.sampled()))
    }

    fn sampled(&self) -> bool {
        let rate = self.config.sample_rate;
        if rate >= 1.0 {
            return true;
        }
        if rate <= 0.0 {
            return false;
        }
        // 53 random bits from a version 4 UUID, as a share of 1.
        let random = (laravel::str::uuid().as_u128() >> 75) as u64;
        #[allow(clippy::cast_precision_loss, reason = "53 bits fit an f64 exactly")]
        let share = random as f64 / (1_u64 << 53) as f64;
        share < rate
    }

    /// Records an entry into `batch`.
    pub(crate) fn record(
        &self,
        batch: &Batch,
        kind: &'static str,
        content: Map<String, Value>,
        tags: Vec<String>,
        family_hash: Option<String>,
    ) {
        if batch.is_closed() {
            return;
        }
        let mut state = batch.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.entries.len() >= MAX_ENTRIES_PER_BATCH {
            state.dropped += 1;
            return;
        }
        state.entries.push(Pending {
            uuid: laravel::str::uuid7().to_string(),
            batch_id: batch.id.clone(),
            kind,
            family_hash,
            content,
            tags,
            at: laravel::now().timestamp(),
        });
    }

    /// Closes `batch`: marks its repeated selects, and moves its entries to the ready list. Later
    /// calls do nothing.
    pub(crate) fn complete(&self, batch: &Batch) {
        if batch.done.swap(true, Ordering::Relaxed) || batch.skip.load(Ordering::Relaxed) {
            return;
        }
        let (mut entries, dropped, route) = {
            let mut state = batch.state.lock().unwrap_or_else(PoisonError::into_inner);
            (std::mem::take(&mut state.entries), state.dropped, state.route.take())
        };
        if entries.is_empty() {
            return;
        }
        self.mark_repeated(&mut entries);
        if let Some(route) = route {
            for entry in entries.iter_mut().filter(|entry| entry.kind == types::REQUEST) {
                entry.content.insert("route".to_owned(), Value::String(route.clone()));
                entry.tags.push(format!("route:{route}"));
            }
        }
        if dropped > 0 {
            let at = entries
                .last()
                .map_or_else(|| laravel::now().timestamp(), |entry| entry.at);
            let Value::Object(content) = json!({
                "level": "warn",
                "message": "Insight stopped recording this batch after its entry limit.",
                "context": { "dropped": dropped },
            }) else {
                return;
            };
            entries.push(Pending {
                uuid: laravel::str::uuid7().to_string(),
                batch_id: batch.id.clone(),
                kind: types::LOG,
                family_hash: None,
                content,
                tags: vec!["warn".to_owned()],
                at,
            });
        }

        let mut ready = self.ready.lock().unwrap_or_else(PoisonError::into_inner);
        ready.extend(entries);
        let over = ready.len().saturating_sub(MAX_READY);
        ready.drain(..over);
    }

    /// Tags selects that ran at least `n_plus_one_threshold` times in the batch.
    fn mark_repeated(&self, entries: &mut [Pending]) {
        let threshold = self.config.n_plus_one_threshold as usize;
        if threshold == 0 {
            return;
        }
        let mut counts: HashMap<String, usize> = HashMap::new();
        for entry in entries.iter().filter(|entry| is_select(entry)) {
            *counts.entry(entry.family_hash.clone().unwrap_or_default()).or_default() += 1;
        }
        for entry in entries.iter_mut().filter(|entry| is_select(entry)) {
            let count = counts[&entry.family_hash.clone().unwrap_or_default()];
            if count >= threshold {
                entry.content.insert("n_plus_one".to_owned(), Value::Bool(true));
                entry.content.insert("repeated".to_owned(), Value::from(count));
                entry.tags.push("n+1".to_owned());
            }
        }
    }

    /// Writes the entries of every finished batch, in a span Insight doesn't record.
    pub(crate) async fn write(&self) -> laravel::Result<()> {
        let ready = std::mem::take(&mut *self.ready.lock().unwrap_or_else(PoisonError::into_inner));
        if ready.is_empty() {
            return Ok(());
        }
        let span = tracing::debug_span!(target: INTERNAL_TARGET, "insight_write");

        async move {
            for chunk in ready.chunks(INSERT_CHUNK) {
                let rows: Vec<Values> = chunk.iter().map(Pending::values).collect();
                db::table(TABLE).insert(rows).await?;
            }
            Ok(())
        }
        .instrument(span)
        .await
    }
}

impl Pending {
    fn values(&self) -> Values {
        let tags = if self.tags.is_empty() {
            String::new()
        } else {
            format!(",{},", self.tags.join(","))
        };

        Values::new()
            .set("uuid", self.uuid.clone())
            .set("batch_id", self.batch_id.clone())
            .set("type", self.kind.to_owned())
            .set("family_hash", self.family_hash.clone())
            .set("content", Value::Object(self.content.clone()).to_string())
            .set("tags", tags)
            .set("created_at", self.at)
    }
}

fn is_select(entry: &Pending) -> bool {
    if entry.kind != types::QUERY {
        return false;
    }
    let sql = entry.content.get("sql").and_then(Value::as_str).unwrap_or_default();
    let sql = sql.trim_start().to_ascii_lowercase();
    sql.starts_with("select") || sql.starts_with("with")
}

/// The family hash of `parts`: the first 16 bytes of their SHA-256, in hex.
pub(crate) fn family(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0]);
    }
    hex::encode(&hasher.finalize()[..16])
}

/// Tags an HTTP status and its class, such as `status:404` and `status:4xx`.
pub(crate) fn status_tags(status: u16) -> Vec<String> {
    vec![format!("status:{status}"), format!("status:{}xx", status / 100)]
}
