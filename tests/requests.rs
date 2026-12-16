mod common;

use crenspire_insight::{Filter, entries, types};
use laravel::Application;
use laravel::testing::prelude::*;
use serde_json::json;

fn requests() -> Filter {
    Filter {
        kind: Some(types::REQUEST.to_owned()),
        ..Filter::default()
    }
}

#[laravel::test(app = common::create)]
async fn a_request_is_recorded_with_its_secrets_hidden(app: Application) -> laravel::Result<()> {
    app.post("/api/orders?api_key=k")
        .header("authorization", "Bearer abc")
        .json(json!({ "item": "book", "password": "hunter2", "nested": { "access_token": "t" } }))
        .await
        .assert_ok();

    let recorded = entries(&requests()).await?;
    assert_eq!(recorded.len(), 1);
    let content = recorded[0].content();
    assert_eq!(content["method"], "POST");
    assert_eq!(content["status"], 200);
    assert_eq!(content["headers"]["authorization"], "********");
    assert_eq!(content["payload"]["item"], "book");
    assert_eq!(content["payload"]["password"], "********");
    assert_eq!(content["payload"]["nested"]["access_token"], "********");
    assert!(content["uri"].as_str().is_some_and(|uri| !uri.contains("api_key=k")));
    assert!(recorded[0].tags().contains(&"status:2xx"));

    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_dashboard_lists_and_shows_entries_without_recording_itself(app: Application) -> laravel::Result<()> {
    app.post("/api/orders")
        .json(json!({ "item": "book" }))
        .await
        .assert_ok();

    app.get("/insight").await.assert_ok().assert_see("POST /api/orders");
    app.get("/insight?refresh=1")
        .await
        .assert_ok()
        .assert_see("Auto-refresh on");
    let recorded = entries(&Filter::default()).await?;
    assert!(
        recorded
            .iter()
            .all(|entry| !entry.content().to_string().contains("/insight"))
    );

    let request = &entries(&requests()).await?[0];
    app.get(format!("/insight/entries/{}", request.uuid))
        .await
        .assert_ok()
        .assert_see("Timeline");
    app.get("/insight/entries/missing").await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn without_a_gate_only_the_local_environment_may_open_the_dashboard() {
    common::bare().create().get("/insight").await.assert_forbidden();
}

#[laravel::test]
async fn turning_insight_off_records_nothing() -> laravel::Result<()> {
    let app = common::configure().with_env("INSIGHT_ENABLED", "false").create();

    app.post("/api/orders").json(json!({})).await.assert_ok();
    app.get("/insight").await.assert_not_found();
    assert!(app.scope(async || entries(&Filter::default()).await).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn a_sample_rate_of_zero_records_nothing() -> laravel::Result<()> {
    let app = common::configure().with_env("INSIGHT_SAMPLE_RATE", "0").create();

    app.post("/api/orders").json(json!({})).await.assert_ok();
    assert!(app.scope(async || entries(&Filter::default()).await).await?.is_empty());

    Ok(())
}

#[laravel::test]
async fn an_invalid_sample_rate_stops_the_application_from_booting() {
    let error = common::configure()
        .with_env("INSIGHT_SAMPLE_RATE", "2")
        .create()
        .boot()
        .await
        .expect_err("booting should fail")
        .to_string();

    assert!(error.contains("INSIGHT_SAMPLE_RATE"));
}
