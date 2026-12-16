//! Reading recorded entries: [`Entry`], [`entries`], [`batch`], and [`find`].

use laravel::db::{self, col};
use laravel::time::Timestamp;
use serde::Serialize;
use serde_json::Value;

/// The table Insight stores its entries in, shared with the Laravel Go package.
pub const TABLE: &str = "insight_entries";

/// The kinds of entries Insight records, stored in the `type` column.
pub mod types {
    /// An incoming HTTP request.
    pub const REQUEST: &str = "request";
    /// A database query.
    pub const QUERY: &str = "query";
    /// A reported error.
    pub const EXCEPTION: &str = "exception";
    /// A log line.
    pub const LOG: &str = "log";
    /// An attempt of a queued job.
    pub const JOB: &str = "job";
    /// An email a mailer sent.
    pub const MAIL: &str = "mail";
    /// An SMS sent.
    pub const NOTIFICATION: &str = "notification";
    /// An outgoing HTTP request.
    pub const CLIENT_REQUEST: &str = "client_request";
    /// A cache hit, miss, write, or removal.
    pub const CACHE: &str = "cache";
    /// A run of a scheduled task.
    pub const SCHEDULE: &str = "schedule";
    /// A console command.
    pub const COMMAND: &str = "command";

    /// Every type, in the order the dashboard shows them.
    pub const ALL: [&str; 11] = [
        REQUEST,
        COMMAND,
        SCHEDULE,
        JOB,
        EXCEPTION,
        LOG,
        QUERY,
        CACHE,
        CLIENT_REQUEST,
        MAIL,
        NOTIFICATION,
    ];
}

/// A recorded entry, a row of the `insight_entries` table.
#[derive(Debug, Clone, Serialize, db::FromRow)]
pub struct Entry {
    /// Orders entries by when they were written.
    pub id: i64,
    /// Identifies the entry in the dashboard's URLs.
    pub uuid: String,
    /// Shared by every entry one request, job, command, or scheduled task recorded.
    pub batch_id: String,
    /// One of the [`types`], such as `query`.
    #[db(rename = "type")]
    pub kind: String,
    /// Shared by entries of the same kind, such as runs of the same SQL, or `None`.
    pub family_hash: Option<String>,
    /// What was recorded, as JSON text. Read it with [`content`](Self::content).
    pub content: String,
    /// The tags wrapped in commas, such as `,slow,n+1,`. Read them with [`tags`](Self::tags).
    pub tags: String,
    /// When the entry was recorded.
    pub created_at: Timestamp,
}

impl Entry {
    /// The entry's content, or `Value::Null` when it isn't JSON.
    #[must_use]
    pub fn content(&self) -> Value {
        serde_json::from_str(&self.content).unwrap_or(Value::Null)
    }

    /// The entry's tags.
    #[must_use]
    pub fn tags(&self) -> Vec<&str> {
        self.tags.split(',').filter(|tag| !tag.is_empty()).collect()
    }
}

/// Narrows the entries that [`entries`] returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Keeps entries of one type, such as `query`.
    pub kind: Option<String>,
    /// Keeps entries with the tag.
    pub tag: Option<String>,
    /// Keeps slow queries.
    pub slow: bool,
    /// Keeps requests with the status, such as `500`, or class of status, such as `5xx`.
    pub status: Option<String>,
    /// Keeps entries written before the entry with this ID, for the next page.
    pub before: Option<i64>,
    /// How many entries to return; 50 when unset.
    pub limit: Option<u64>,
}

/// Returns the latest entries that match `filter`, newest first.
///
/// # Errors
///
/// Fails when the query fails.
pub async fn entries(filter: &Filter) -> laravel::Result<Vec<Entry>> {
    let mut query = db::table(TABLE)
        .order_by(col("id").desc())
        .limit(filter.limit.unwrap_or(50));
    if let Some(kind) = &filter.kind {
        query = query.filter(col("type").eq(kind.clone()));
    }
    let tags = [
        filter.tag.clone(),
        filter.slow.then(|| "slow".to_owned()),
        filter
            .status
            .as_ref()
            .map(|status| format!("status:{}", status.to_ascii_lowercase())),
    ];
    for tag in tags.into_iter().flatten() {
        query = query.filter(col("tags").like(format!("%,{tag},%")));
    }
    if let Some(before) = filter.before {
        query = query.filter(col("id").lt(before));
    }

    query.get().await
}

/// Returns every entry of the batch, in the order they were recorded.
///
/// # Errors
///
/// Fails when the query fails.
pub async fn batch(batch_id: &str) -> laravel::Result<Vec<Entry>> {
    db::table(TABLE)
        .filter(col("batch_id").eq(batch_id.to_owned()))
        .order_by(col("id").asc())
        .get()
        .await
}

/// Returns the entry with `uuid`, or `None`.
///
/// # Errors
///
/// Fails when the query fails.
pub async fn find(uuid: &str) -> laravel::Result<Option<Entry>> {
    db::table(TABLE).filter(col("uuid").eq(uuid.to_owned())).first().await
}
