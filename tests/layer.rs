mod common;

use crenspire_insight::{Filter, Insight, entries, prune, types};
use laravel::Application;
use laravel::db;
use laravel::testing::prelude::*;
use tracing::Instrument;
use tracing_subscriber::layer::SubscriberExt;

/// Runs `work` in a request span, with Insight's layer installed, as the application's logger would.
async fn in_request(app: &Application, work: impl Future<Output = laravel::Result<()>>) -> laravel::Result<()> {
    let insight = app.resolve::<Insight>().await;
    let subscriber = tracing_subscriber::registry().with(insight.layer());
    let _guard = tracing::subscriber::set_default(subscriber);

    let span = tracing::info_span!(target: "laravel::request", "request", id = "req-1");
    work.instrument(span).await?;
    insight.flush().await
}

#[laravel::test(app = common::create)]
async fn the_framework_lines_of_a_request_become_its_entries(app: Application) -> laravel::Result<()> {
    in_request(&app, async {
        tracing::debug!(target: "laravel::cache", store = "database", key = "settings", duration_ms = 0.4, "Cache missed");
        tracing::debug!(target: "laravel::http::client", status = 503_u64, duration_ms = 12.0, "GET https://api.example.com/rates 503 12ms");
        tracing::info!(order = 7, "Order placed");
        for _ in 0..5 {
            db::table("insight_entries").count().await?;
        }
        Ok(())
    })
    .await?;

    let all = entries(&Filter::default()).await?;
    let kinds: Vec<&str> = all.iter().map(|entry| entry.kind.as_str()).collect();
    for kind in [types::CACHE, types::CLIENT_REQUEST, types::LOG, types::QUERY] {
        assert!(kinds.contains(&kind), "no {kind} entry in {kinds:?}");
    }
    assert!(all.iter().all(|entry| entry.batch_id == all[0].batch_id));

    let repeated = entries(&Filter {
        tag: Some("n+1".to_owned()),
        ..Filter::default()
    })
    .await?;
    assert_eq!(repeated.len(), 5);

    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_prune_command_deletes_old_entries(app: Application) -> laravel::Result<()> {
    in_request(&app, async {
        tracing::info!("Kept");
        Ok(())
    })
    .await?;

    app.command("insight:prune --hours=1").await.assert_successful();
    assert_eq!(entries(&Filter::default()).await?.len(), 1);
    assert_eq!(prune(1).await?, 0);

    Ok(())
}
