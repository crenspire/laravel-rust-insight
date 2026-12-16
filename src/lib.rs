//! A lightweight debug dashboard for [Laravel Rust](https://laravel.com/rust) applications.
//!
//! Insight records what each request, queued job, console command, and scheduled task did (its
//! queries, log lines, reported errors, cache operations, emails, and outgoing HTTP requests) into
//! the `insight_entries` table, and serves pages under `/insight` that list the entries and show
//! each request's timeline. Entries collect in memory while the work runs and are written in one
//! batch when it ends, in the background.
//!
//! This crate targets Laravel Rust 0.3, which is in beta, and may need changes when the framework
//! releases breaking changes.
//!
//! # Installation
//!
//! ```ignore
//! use crenspire_insight::InsightServiceProvider;
//! use laravel::Application;
//!
//! Application::configure().with_providers(|providers| {
//!     providers.add(InsightServiceProvider::new().allow_user(|user: &User| user.is_admin));
//! });
//! ```
//!
//! Insight is on when `INSIGHT_ENABLED` is true, which it is by default only while `APP_ENV` is
//! `local`. [`InsightConfig`] lists every variable; they, the table, and its columns are the
//! Laravel Go package's, so both can share a database.

#![deny(missing_docs)]

mod config;
mod dashboard;
mod entry;
mod layer;
mod middleware;
mod prune;
mod recorder;
mod watchers;

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::container::{Container, Inject, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::time::ToSpan;

pub use crate::config::InsightConfig;
pub use crate::dashboard::{InsightGate, index, show};
pub use crate::entry::{Entry, Filter, TABLE, batch, entries, find, types};
pub use crate::layer::InsightLayer;
pub use crate::middleware::Watch;
pub use crate::prune::{PRUNE_COMMAND, prune};
use crate::recorder::Recorder;

laravel::db::migrations!(fn migrations = "database/migrations");

/// The package's service, which shares the entries recorded in memory. Inject it with
/// `Inject<Insight>`.
#[derive(Debug, Clone)]
pub struct Insight {
    recorder: Arc<Recorder>,
}

impl Insight {
    /// The settings the package registered with.
    #[must_use]
    pub fn config(&self) -> &InsightConfig {
        &self.recorder.config
    }

    /// Writes the entries of every finished batch. Insight does it at the end of each request, job,
    /// command, and task, and every five seconds, so call it yourself only in tests.
    ///
    /// # Errors
    ///
    /// Fails when the insert fails.
    pub async fn flush(&self) -> laravel::Result<()> {
        self.recorder.write().await
    }

    /// A `tracing` layer that records into this application's entries. The provider adds one to
    /// the application's logger; tests, which have no logger, install one themselves.
    #[must_use]
    pub fn layer(&self) -> InsightLayer {
        InsightLayer {
            recorder: Arc::clone(&self.recorder),
        }
    }
}

/// The package's service provider. Register it in `src/app.rs`, with the [`InsightGate`] that
/// decides who may open the dashboard:
///
/// ```no_run
/// use crenspire_insight::InsightServiceProvider;
/// use laravel::Application;
///
/// Application::configure().with_providers(|providers| {
///     providers.add(InsightServiceProvider::new().allow(|request| request.ip().is_loopback()));
/// });
/// ```
#[derive(Debug, Clone, Default)]
pub struct InsightServiceProvider {
    gate: InsightGate,
}

impl InsightServiceProvider {
    /// A provider whose gate lets in only requests in the `local` environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets in the requests whose authenticated user of type `U` passes `allowed`. See
    /// [`InsightGate::allow_user`].
    #[must_use]
    pub fn allow_user<U, F>(mut self, allowed: F) -> Self
    where
        U: laravel::auth::Authenticatable,
        F: Fn(&U) -> bool + Send + Sync + 'static,
    {
        self.gate.allow_user(allowed);
        self
    }

    /// Lets in the requests that `allowed` approves. See [`InsightGate::allow`].
    #[must_use]
    pub fn allow<F>(mut self, allowed: F) -> Self
    where
        F: Fn(&laravel::http::Request) -> bool + Send + Sync + 'static,
    {
        self.gate.allow(allowed);
        self
    }
}

impl ServiceProvider for InsightServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        // The table and the prune command exist in every environment, so the schema stays the same
        // and old entries can be pruned after Insight is turned off.
        app.migrations().add(migrations());
        app.discover(env!("CARGO_CRATE_NAME"));
        app.instance(self.gate.clone());
        let config = app.config().section::<InsightConfig>().clone();
        let enabled = config.is_enabled(&app.config().app.env);
        let recorder = Arc::new(Recorder::new(config.clone()));
        app.instance(Insight {
            recorder: Arc::clone(&recorder),
        });
        if config.schedule_prune {
            app.schedule().command(PRUNE_COMMAND).hourly();
        }
        if !enabled {
            return;
        }

        app.views().namespace("insight", laravel::embed!("resources/views"));
        app.routing().assets("insight", laravel::embed!("public"));
        let base = config.base();
        app.routing().web(move |route| {
            route.prefix(&base).group(|route| {
                route.get("/", dashboard::index);
                route.get("/entries/{entry}", dashboard::show);
            });
        });
        app.middleware().prepend(Watch {
            recorder: Arc::clone(&recorder),
        });
        app.logging().layer(InsightLayer {
            recorder: Arc::clone(&recorder),
        });
        let reporter = Arc::clone(&recorder);
        app.errors().report_all(move |error| {
            if reporter.config.exceptions {
                watchers::record_exception(&reporter, error);
            }
        });
        app.events()
            .listen(watchers::task_finished)
            .listen(watchers::task_skipped);
        app.ticks()
            .every(5.seconds(), flush_tick)
            .name("insight:flush")
            .run_on_shutdown();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let config = app.config().section::<InsightConfig>();
        let problems = config.problems();
        if !problems.is_empty() {
            return Err(laravel::abort_with(500, format!("insight: {}", problems.join("\n"))));
        }
        if config.is_enabled(&app.config().app.env) && config.queries {
            let recorder = Arc::clone(&app.resolve::<Insight>().await?.recorder);
            laravel::db::listen(move |query| watchers::record_query(&recorder, query));
        }

        Ok(())
    }
}

/// The `insight:flush` tick: writes what finished batches left waiting.
async fn flush_tick(insight: Inject<Insight>) -> laravel::Result<()> {
    insight.flush().await
}
