//! Deleting old entries: [`prune`] and the `insight:prune` command.

use laravel::config::Section;
use laravel::console::{Console, command};
use laravel::db::{self, col};
use laravel::time::Span;

use crate::config::InsightConfig;
use crate::entry::TABLE;
use crate::recorder::INTERNAL_TARGET;

/// The name of the command that deletes old entries.
pub const PRUNE_COMMAND: &str = "insight:prune";

/// Deletes the entries recorded more than `hours` hours ago, and returns how many it deleted.
///
/// # Errors
///
/// Fails when `hours` is too large to subtract from now, or when the delete fails.
pub async fn prune(hours: u32) -> laravel::Result<u64> {
    use tracing::Instrument as _;

    let cutoff = laravel::now()
        .checked_sub(Span::new().try_hours(i64::from(hours))?)?
        .timestamp();
    db::table(TABLE)
        .filter(col("created_at").lt(cutoff))
        .delete()
        .instrument(tracing::debug_span!(target: INTERNAL_TARGET, "insight_prune"))
        .await
}

/// Delete Insight entries older than the retention period.
#[command("insight:prune")]
pub async fn prune_command(
    /// Delete entries older than this many hours (INSIGHT_PRUNE_HOURS unless given).
    #[arg(long)]
    hours: Option<u32>,
    config: Section<InsightConfig>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let hours = hours.unwrap_or(config.prune_hours);
    if hours == 0 {
        console.error("`--hours` must be 1 or more.");

        return Ok(2);
    }

    let deleted = prune(hours).await?;
    console.success(format!("Deleted {deleted} Insight entries older than {hours} hours."));

    Ok(0)
}
