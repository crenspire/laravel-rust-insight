//! The global middleware that records each request.

use std::sync::Arc;
use std::time::Instant;

use http_body::Body as _;
use laravel::http::{HeaderMap, Middleware, Next, Request, Response, header};
use serde_json::{Map, Value};

use crate::entry::types;
use crate::layer::current_batch;
use crate::recorder::{Recorder, status_tags};

/// What hidden values are replaced by.
pub(crate) const HIDDEN: &str = "********";

/// Headers whose values are never recorded.
const HIDDEN_HEADERS: [&str; 7] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-csrf-token",
    "x-xsrf-token",
    "x-api-key",
];

/// Fields whose values are never recorded, besides any whose name contains `password`, `token`,
/// or `secret`.
const HIDDEN_PARAMETERS: [&str; 6] = ["_token", "api_key", "secret", "card_number", "cvc", "cvv"];

/// How much of a body Insight reads to record its payload.
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024;

/// Records each request: its method, URI, status, duration, headers, payload, and response size.
/// The service provider prepends it to the global middleware. Remove it with
/// `middleware.remove::<Watch>()` to stop recording requests.
#[derive(Clone)]
pub struct Watch {
    pub(crate) recorder: Arc<Recorder>,
}

impl std::fmt::Debug for Watch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Watch")
    }
}

impl Middleware for Watch {
    async fn handle(&self, mut request: Request, next: Next) -> laravel::Result<Response> {
        let config = &self.recorder.config;
        let batch = current_batch();
        if config.ignores_path(request.path()) {
            if let Some(batch) = batch {
                batch.skip();
            }
            return Ok(next.run(request).await);
        }
        // Without Insight's layer (in tests), the request gets a batch of its own.
        let batch = batch.unwrap_or_else(|| self.recorder.open(crate::recorder::Kind::Request));
        if batch.is_closed() || !config.requests {
            return Ok(next.run(request).await);
        }

        let started = Instant::now();
        let payload = self.payload(&mut request).await;
        let mut content = Map::new();
        content.insert("method".to_owned(), Value::from(request.method().as_str()));
        content.insert("uri".to_owned(), Value::from(self.redacted_uri(&request)));
        content.insert("ip".to_owned(), Value::from(request.ip().to_string()));
        content.insert("request_id".to_owned(), request.id().map_or(Value::Null, Value::from));
        content.insert("headers".to_owned(), headers(request.headers()));
        content.insert("payload".to_owned(), payload);
        let method = request.method().as_str().to_ascii_lowercase();

        let response = next.run(request).await;

        let status = response.status().as_u16();
        let size = response.body().size_hint().exact().or_else(|| {
            response
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok()?.parse().ok())
        });
        content.insert("status".to_owned(), Value::from(status));
        content.insert(
            "duration_ms".to_owned(),
            Value::from(started.elapsed().as_secs_f64() * 1000.0),
        );
        content.insert("response_headers".to_owned(), headers(response.headers()));
        content.insert("response_size".to_owned(), size.map_or(Value::Null, Value::from));
        let mut tags = status_tags(status);
        tags.push(format!("method:{method}"));
        self.recorder.record(&batch, types::REQUEST, content, tags, None);
        self.recorder.complete(&batch);

        let recorder = Arc::clone(&self.recorder);
        if config.asynchronous {
            let _ = laravel::task::background(async move { recorder.write().await });
        } else if let Err(error) = recorder.write().await {
            laravel::report(error);
        }

        Ok(response)
    }
}

impl Watch {
    /// The request's JSON or form body with hidden fields replaced, a note for a body Insight
    /// doesn't read, or `null` for none.
    async fn payload(&self, request: &mut Request) -> Value {
        let media_type = request
            .header(header::CONTENT_TYPE)
            .and_then(|value| value.split(';').next())
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let json = media_type == "application/json" || media_type.ends_with("+json");
        let form = media_type == "application/x-www-form-urlencoded";
        if media_type.is_empty() {
            return Value::Null;
        }
        if !json && !form {
            return Value::from(format!("({media_type} body not recorded)"));
        }
        let length = request
            .header(header::CONTENT_LENGTH)
            .and_then(|value| value.parse::<u64>().ok());
        if !length.is_some_and(|length| length <= MAX_PAYLOAD_BYTES) {
            return Value::from("(body without a length or over 64 KiB not recorded)");
        }
        // The handler reads the same buffered input, so loading it here changes nothing for it. A
        // body that fails to load fails the same way when the handler reads it.
        if request.load_input().await.is_err() {
            return Value::Null;
        }
        let Some(body) = request.content() else {
            return Value::Null;
        };
        if form {
            let mut fields = Map::new();
            for (key, value) in form_urlencoded::parse(body) {
                let value = if self.hides(&key) {
                    HIDDEN.to_owned()
                } else {
                    value.into_owned()
                };
                fields.insert(key.into_owned(), Value::from(value));
            }
            return Value::Object(fields);
        }
        match serde_json::from_slice::<Value>(body) {
            Ok(value) => self.redact(value),
            Err(_) => Value::from("(malformed JSON body)"),
        }
    }

    /// `value` with the values of hidden fields replaced, at any depth.
    pub(crate) fn redact(&self, value: Value) -> Value {
        match value {
            Value::Object(object) => Value::Object(
                object
                    .into_iter()
                    .map(|(key, value)| {
                        let value = if self.hides(&key) {
                            Value::from(HIDDEN)
                        } else {
                            self.redact(value)
                        };
                        (key, value)
                    })
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.redact(item)).collect()),
            other => other,
        }
    }

    /// The request's path and query string, with hidden fields' values replaced.
    fn redacted_uri(&self, request: &Request) -> String {
        let uri = request.uri();
        let Some(query) = uri.query() else {
            return uri.path().to_owned();
        };
        let query: String = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(form_urlencoded::parse(query.as_bytes()).map(|(key, value)| {
                let value = if self.hides(&key) { HIDDEN.into() } else { value };
                (key, value)
            }))
            .finish();
        format!("{}?{query}", uri.path())
    }

    /// Whether the field named `key` is hidden.
    fn hides(&self, key: &str) -> bool {
        let lower = key.to_ascii_lowercase();
        ["password", "token", "secret"].iter().any(|word| lower.contains(word))
            || HIDDEN_PARAMETERS.contains(&lower.as_str())
            || self
                .recorder
                .config
                .hidden_parameters
                .iter()
                .any(|name| name.eq_ignore_ascii_case(key))
    }
}

/// `headers` as JSON, with credentials' values replaced.
fn headers(headers: &HeaderMap) -> Value {
    let mut out = Map::new();
    for (name, value) in headers {
        let value = if HIDDEN_HEADERS.contains(&name.as_str()) {
            HIDDEN.to_owned()
        } else {
            String::from_utf8_lossy(value.as_bytes()).into_owned()
        };
        match out.get_mut(name.as_str()) {
            Some(Value::String(existing)) => {
                existing.push_str(", ");
                existing.push_str(&value);
            }
            _ => {
                out.insert(name.as_str().to_owned(), Value::from(value));
            }
        }
    }
    Value::Object(out)
}
