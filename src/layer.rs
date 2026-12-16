//! The `tracing` layer that groups each request's, command's, job's, and task's work into a batch,
//! and records the framework's log lines as entries.

use std::fmt;
use std::sync::Arc;

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Registry;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::registry::LookupSpan;

use crate::entry::types;
use crate::recorder::{Batch, INTERNAL_TARGET, Kind, Recorder, family, status_tags};

/// A span's batch, kept in the span's extensions.
struct Tracked(Arc<Batch>);

/// Insight's `tracing` layer. The service provider adds it to the application's logger, so you only
/// need it in tests, which have no logger:
///
/// ```ignore
/// let insight = app.resolve::<Insight>().await?;
/// let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(insight.layer()));
/// ```
#[derive(Clone)]
pub struct InsightLayer {
    pub(crate) recorder: Arc<Recorder>,
}

impl fmt::Debug for InsightLayer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("InsightLayer")
    }
}

impl<S> Layer<S> for InsightLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        let metadata = attrs.metadata();
        let name = || {
            let mut fields = Fields::default();
            attrs.record(&mut fields);
            fields
        };
        let batch = match (metadata.target(), metadata.name()) {
            ("laravel::request", "request") => Some(self.recorder.open(Kind::Request)),
            ("laravel::console", "command") => Some(self.work(Kind::Command, "command", name())),
            ("laravel::queue", "job") => Some(self.work(Kind::Job, "job", name())),
            ("laravel::schedule", "scheduled_task") => Some(self.work(Kind::Schedule, "task", name())),
            ("laravel::tick", _) | (INTERNAL_TARGET, _) => Some(Batch::skipped()),
            _ => span.parent().and_then(|parent| {
                parent
                    .extensions()
                    .get::<Tracked>()
                    .map(|tracked| Arc::clone(&tracked.0))
            }),
        };
        if let Some(batch) = batch {
            span.extensions_mut().insert(Tracked(batch));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(id) else { return };
        if (span.metadata().target(), span.metadata().name()) != ("laravel::request", "request") {
            return;
        }
        let mut fields = Fields::default();
        values.record(&mut fields);
        let route = fields.string("route");
        if !route.is_empty()
            && let Some(tracked) = span.extensions().get::<Tracked>()
        {
            tracked.0.set_route(route);
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let Some(batch) = ctx
            .event_span(event)
            .and_then(|span| span.extensions().get::<Tracked>().map(|tracked| Arc::clone(&tracked.0)))
        else {
            return;
        };
        if batch.is_closed() {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        self.observe(&batch, event.metadata().target(), *event.metadata().level(), fields);
    }

    fn on_close(&self, id: Id, ctx: Context<'_, S>) {
        let Some(span) = ctx.span(&id) else { return };
        let root = matches!(
            (span.metadata().target(), span.metadata().name()),
            ("laravel::request", "request") | ("laravel::console", "command") | ("laravel::schedule", "scheduled_task")
        );
        if root && let Some(tracked) = span.extensions().get::<Tracked>() {
            self.recorder.complete(&tracked.0);
        }
    }
}

impl InsightLayer {
    /// Opens the batch of a command, job, or task, unless its name is ignored.
    fn work(&self, kind: Kind, name_field: &str, fields: Fields) -> Arc<Batch> {
        let name = fields.string(name_field);
        if kind != Kind::Job && self.recorder.config.ignores_command(&name) {
            return Batch::skipped();
        }
        let batch = self.recorder.open(kind);
        batch.set_work(fields.0);
        batch
    }

    /// Records the entry a log line stands for.
    fn observe(&self, batch: &Batch, target: &str, level: Level, mut fields: Fields) {
        let config = &self.recorder.config;
        let message = fields.take_message();
        let record = |kind, content, tags, family| self.recorder.record(batch, kind, content, tags, family);

        match target {
            "laravel::cache" if message.starts_with("Cache ") => {
                if config.cache {
                    let operation = match message.as_str() {
                        "Cache hit" => "hit",
                        "Cache missed" => "missed",
                        "Cache key written" => "written",
                        "Cache key forgotten" => "forgotten",
                        _ => "flushed",
                    };
                    let mut content = fields.0;
                    content.insert("type".to_owned(), Value::from(operation));
                    record(types::CACHE, content, vec![operation.to_owned()], None);
                }
            }
            "laravel::mail" if message == "Mail sent" => {
                if config.mail {
                    record(types::MAIL, fields.0, Vec::new(), None);
                }
            }
            "laravel::sms" if message == "SMS sent" => {
                if config.notifications {
                    let mut content = fields.0;
                    content.insert("channel".to_owned(), Value::from("sms"));
                    record(types::NOTIFICATION, content, vec!["sms".to_owned()], None);
                }
            }
            "laravel::http::client" => {
                if config.client_requests {
                    let mut parts = message.split(' ');
                    let method = parts.next().unwrap_or_default().to_owned();
                    let url = parts.next().unwrap_or_default().to_owned();
                    let status = fields.0.get("status").and_then(Value::as_u64);
                    let tags = status
                        .and_then(|status| u16::try_from(status).ok())
                        .map_or_else(|| vec!["failed".to_owned()], status_tags);
                    let mut content = fields.0;
                    content.insert("method".to_owned(), Value::from(method));
                    content.insert("url".to_owned(), Value::from(url));
                    record(types::CLIENT_REQUEST, content, tags, None);
                }
            }
            "laravel::console" if message == "Command finished" => {
                // The command's span closes after this line, but the process may end first.
                if config.commands && batch.kind == Some(Kind::Command) {
                    let exit = fields.0.get("exit_code").and_then(Value::as_i64).unwrap_or_default();
                    let mut tags = vec![format!("exit:{exit}")];
                    if exit != 0 {
                        tags.push("failed".to_owned());
                    }
                    let mut content = batch.work();
                    if let Some(command) = content.remove("command") {
                        content.insert("name".to_owned(), command);
                    }
                    content.extend(fields.0);
                    record(types::COMMAND, content, tags, None);
                }
                self.recorder.complete(batch);
                self.flush_in_background();
            }
            "laravel::queue" if message == "Job processed" => {
                if config.jobs {
                    let mut content = batch.work();
                    let name = content
                        .get("job")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let outcome = fields
                        .0
                        .get("outcome")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    content.insert("name".to_owned(), Value::from(name.clone()));
                    content.extend(fields.0);
                    let family = family(&[&name]);
                    record(types::JOB, content, vec![format!("job:{name}"), outcome], Some(family));
                }
                self.recorder.complete(batch);
                self.flush_in_background();
            }
            // The request's summary line: the middleware records the request itself.
            "laravel::request" => {}
            // Reported errors: the error reporter records them with their type and location.
            target if target.starts_with("laravel::errors") => {}
            _ => {
                if config.logs && level <= config.min_level() {
                    let name = level.as_str().to_ascii_lowercase();
                    let family = family(&[&name, &message]);
                    let mut content = Map::new();
                    content.insert("level".to_owned(), Value::from(name.clone()));
                    content.insert("message".to_owned(), Value::from(message));
                    content.insert("target".to_owned(), Value::from(target));
                    content.insert("context".to_owned(), Value::Object(fields.0));
                    record(types::LOG, content, vec![name], Some(family));
                }
            }
        }
    }

    /// Writes the finished batches in the background, when the line was logged in the application.
    fn flush_in_background(&self) {
        if laravel::context::Context::current().is_none() {
            return;
        }
        let recorder = Arc::clone(&self.recorder);
        let _ = laravel::task::background(async move { recorder.write().await });
    }
}

/// The batch of the span the current code runs in, if Insight's layer is installed.
pub(crate) fn current_batch() -> Option<Arc<Batch>> {
    tracing::Span::current()
        .with_subscriber(|(id, dispatch)| {
            let registry = dispatch.downcast_ref::<Registry>()?;
            let span = registry.span(id)?;
            span.extensions().get::<Tracked>().map(|tracked| Arc::clone(&tracked.0))
        })
        .flatten()
}

/// A log line's or span's fields, as JSON.
#[derive(Default)]
pub(crate) struct Fields(pub(crate) Map<String, Value>);

impl Fields {
    fn string(&self, name: &str) -> String {
        match self.0.get(name) {
            Some(Value::String(value)) => value.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        }
    }

    fn take_message(&mut self) -> String {
        match self.0.remove("message") {
            Some(Value::String(message)) => message,
            Some(other) => other.to_string(),
            None => String::new(),
        }
    }
}

impl Visit for Fields {
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.0.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.0.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.0.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        let value = u64::try_from(value).map_or_else(|_| Value::from(value.to_string()), Value::from);
        self.0.insert(field.name().to_owned(), value);
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.0.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.0.insert(field.name().to_owned(), Value::from(value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.0
            .insert(field.name().to_owned(), Value::from(format!("{value:?}")));
    }
}
