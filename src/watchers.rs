//! The watchers that hook into the framework outside the log: queries, reported errors, and
//! scheduled tasks.

use std::sync::Arc;

use laravel::container::Inject;
use laravel::db::QueryInfo;
use laravel::event::Event;
use laravel::schedule::events::{ScheduledTaskFinished, ScheduledTaskSkipped};
use laravel::schedule::{TaskInfo, TaskResult};
use serde_json::{Map, Value, json};

use crate::Insight;
use crate::entry::types;
use crate::layer::current_batch;
use crate::recorder::{Kind, Recorder, family};

/// Records a query into the batch of the code that ran it: its SQL with placeholders, the types of
/// its bindings (and the values of those bound with `bind_visible`), where it was built, and how
/// long it took.
pub(crate) fn record_query(recorder: &Recorder, query: &QueryInfo) {
    let Some(batch) = current_batch() else { return };
    let config = &recorder.config;
    let duration = query.elapsed.as_secs_f64() * 1000.0;
    #[allow(clippy::cast_precision_loss, reason = "a threshold in milliseconds")]
    let slow = config.slow_query_ms > 0 && duration >= config.slow_query_ms as f64;
    let bindings: Vec<Value> = query
        .bindings
        .iter()
        .map(|binding| json!({ "type": binding.type_name, "value": binding.value }))
        .collect();
    let Value::Object(content) = json!({
        "sql": query.sql,
        "bindings": bindings,
        "duration_ms": duration,
        "connection": query.connection,
        "location": format!("{}:{}", query.location.file(), query.location.line()),
        "slow": slow,
    }) else {
        return;
    };
    let tags = if slow { vec!["slow".to_owned()] } else { Vec::new() };
    recorder.record(&batch, types::QUERY, content, tags, Some(family(&[&query.sql])));
}

/// Records a reported error into the batch of the code that reported it.
pub(crate) fn record_exception(recorder: &Recorder, error: &laravel::Error) {
    let Some(batch) = current_batch() else { return };
    let class = error.type_name();
    let location = error.location().map(ToString::to_string).unwrap_or_default();
    let chain: Vec<String> = error.chain().map(ToString::to_string).collect();
    let Value::Object(content) = json!({
        "class": class,
        "message": error.to_string(),
        "location": location,
        "status": error.status().as_u16(),
        "chain": chain,
    }) else {
        return;
    };
    recorder.record(
        &batch,
        types::EXCEPTION,
        content,
        vec![class.to_owned()],
        Some(family(&[class, &location])),
    );
}

/// Records a scheduled task's run, then writes its batch.
pub(crate) async fn task_finished(
    event: Event<ScheduledTaskFinished>,
    insight: Inject<Insight>,
) -> laravel::Result<()> {
    let result: &TaskResult = &event.result;
    let mut content = task_content(&result.task);
    let outcome = if result.succeeded() { "finished" } else { "failed" };
    content.insert("outcome".to_owned(), Value::from(outcome));
    content.insert("exit_code".to_owned(), json!(result.exit_code));
    content.insert(
        "duration_ms".to_owned(),
        Value::from(result.duration.as_secs_f64() * 1000.0),
    );
    content.insert(
        "error".to_owned(),
        result
            .error
            .as_ref()
            .map_or(Value::Null, |error| Value::from(error.to_string())),
    );
    let tags = vec![outcome.to_owned(), format!("exit:{}", result.exit_code.unwrap_or(-1))];
    record_task(&insight.recorder, &result.task, content, tags).await
}

/// Records a due task that a check, window, or lock kept from running.
pub(crate) async fn task_skipped(event: Event<ScheduledTaskSkipped>, insight: Inject<Insight>) -> laravel::Result<()> {
    let mut content = task_content(&event.task);
    content.insert("outcome".to_owned(), Value::from("skipped"));
    record_task(&insight.recorder, &event.task, content, vec!["skipped".to_owned()]).await
}

async fn record_task(
    recorder: &Arc<Recorder>,
    task: &TaskInfo,
    content: Map<String, Value>,
    tags: Vec<String>,
) -> laravel::Result<()> {
    let config = &recorder.config;
    if !config.schedule || config.ignores_command(&task.name) {
        return Ok(());
    }
    // In the task's span when the layer is installed, or else in a batch of its own.
    let batch = current_batch().unwrap_or_else(|| recorder.open(Kind::Schedule));
    recorder.record(&batch, types::SCHEDULE, content, tags, Some(family(&[&task.name])));
    recorder.complete(&batch);
    recorder.write().await
}

fn task_content(task: &TaskInfo) -> Map<String, Value> {
    let mut content = Map::new();
    content.insert("name".to_owned(), Value::from(task.name.clone()));
    content.insert(
        "command".to_owned(),
        task.command.clone().map_or(Value::Null, Value::from),
    );
    content.insert("arguments".to_owned(), json!(task.arguments));
    content.insert("expression".to_owned(), Value::from(task.expression.clone()));
    content
}
