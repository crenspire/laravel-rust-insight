#![allow(dead_code)]

use crenspire_insight::InsightServiceProvider;
use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use laravel::http::Json;
use serde_json::{Value, json};

/// The test application: Insight on, writing each request's entries before it returns, and open to
/// every visitor.
pub fn configure() -> ApplicationBuilder {
    with(InsightServiceProvider::new().allow(|_| true))
}

/// The test application without a gate.
pub fn bare() -> ApplicationBuilder {
    with(InsightServiceProvider::new())
}

/// The test application with `provider`.
fn with(provider: InsightServiceProvider) -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DATABASE_URL", "sqlite::memory:")
        .with_env("INSIGHT_ENABLED", "true")
        .with_env("INSIGHT_ASYNC", "false")
        .with_providers(|providers| {
            providers.add(provider);
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.post("/orders", orders);
            });
        })
        .refresh_database()
}

pub fn create() -> Application {
    configure().create()
}

/// `POST /api/orders`.
pub async fn orders(Json(order): Json<Value>) -> Json<Value> {
    tracing::info!(order = %order, "Order placed");
    Json(json!({ "id": 7 }))
}
