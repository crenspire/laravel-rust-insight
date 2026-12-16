//! The dashboard's pages and who may open them.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::auth::Authenticatable;
use laravel::config::app::Environment;
use laravel::container::Inject;
use laravel::http::{Request, Response};
use laravel::routing::Params;
use laravel::view::view;
use serde_json::{Value, json};

use crate::Insight;
use crate::entry::{self, Entry, Filter, types};

type Decision<'a> = Pin<Box<dyn Future<Output = laravel::Result<bool>> + Send + 'a>>;
type Check = Arc<dyn for<'a> Fn(&'a Request) -> Decision<'a> + Send + Sync>;

/// Boxes a check, so the closure's signature is inferred from this bound.
fn check<F>(check: F) -> Check
where
    F: for<'a> Fn(&'a Request) -> Decision<'a> + Send + Sync + 'static,
{
    Arc::new(check)
}

/// Decides who may open the dashboard. Unless the application defines it, only requests in the
/// `local` environment may. Define it on the
/// [`InsightServiceProvider`](crate::InsightServiceProvider):
///
/// ```ignore
/// Application::configure().with_providers(|providers| {
///     providers.add(InsightServiceProvider::new().allow_user(|user: &User| user.is_admin));
/// });
/// ```
#[derive(Default, Clone)]
pub struct InsightGate {
    check: Option<Check>,
}

impl fmt::Debug for InsightGate {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InsightGate")
            .field("defined", &self.check.is_some())
            .finish()
    }
}

impl InsightGate {
    /// Lets in the requests whose authenticated user of type `U` passes `allowed`. Guests are kept
    /// out. The dashboard's routes are in the `web` group, so your session guard authenticates them.
    pub fn allow_user<U, F>(&mut self, allowed: F) -> &mut Self
    where
        U: Authenticatable,
        F: Fn(&U) -> bool + Send + Sync + 'static,
    {
        let allowed = Arc::new(allowed);
        self.check = Some(check(move |request| {
            let allowed = Arc::clone(&allowed);
            Box::pin(async move { Ok(request.user::<U>().await?.is_some_and(|user| allowed(&user))) })
        }));
        self
    }

    /// Lets in the requests that `allowed` approves, such as by an IP address or a header.
    pub fn allow<F>(&mut self, allowed: F) -> &mut Self
    where
        F: Fn(&Request) -> bool + Send + Sync + 'static,
    {
        let allowed = Arc::new(allowed);
        self.check = Some(check(move |request| {
            let decision = allowed(request);
            Box::pin(async move { Ok(decision) })
        }));
        self
    }

    /// Whether `request` may open the dashboard.
    ///
    /// # Errors
    ///
    /// Fails when looking up the user fails.
    pub async fn allows(&self, request: &Request) -> laravel::Result<bool> {
        match &self.check {
            Some(decide) => decide(request).await,
            None => Ok(matches!(laravel::config().app.env, Environment::Local)),
        }
    }
}

/// Fails with `403 Forbidden` unless the gate lets `request` in.
async fn authorize(request: &Request, gate: &InsightGate) -> laravel::Result<()> {
    if gate.allows(request).await? {
        return Ok(());
    }
    Err(laravel::abort(403))
}

/// `GET {INSIGHT_PATH}?type=&tag=&slow=1&status=&before=&refresh=1`: the latest entries.
///
/// # Errors
///
/// Fails with `403` for visitors the gate keeps out, and when reading the entries fails.
pub async fn index(insight: Inject<Insight>, gate: Inject<InsightGate>, request: Request) -> laravel::Result<Response> {
    authorize(&request, &gate).await?;
    let query = Query::of(&request);
    let filter = Filter {
        kind: query.get("type"),
        tag: query.get("tag"),
        slow: query.get("slow").as_deref() == Some("1"),
        status: query.get("status"),
        before: query.get("before").and_then(|before| before.parse().ok()),
        limit: Some(50),
    };
    let found = entry::entries(&filter).await?;
    let base = insight.config().base();
    let refresh = query.get("refresh").as_deref() == Some("1");
    let next = (found.len() == 50).then(|| {
        let last = found.last().map_or(0, |entry| entry.id);
        format!("{base}?{}", query.with("before", Some(&last.to_string())))
    });
    let current = filter.kind.clone().unwrap_or_default();
    let tabs: Vec<Value> = std::iter::once("")
        .chain(types::ALL)
        .map(|kind| {
            let mut link = Query::default();
            link.set("type", (!kind.is_empty()).then_some(kind));
            link.set("refresh", refresh.then_some("1"));
            json!({
                "type": kind,
                "label": label(kind),
                "url": format!("{base}?{}", link.encode()),
                "active": kind == current,
            })
        })
        .collect();
    let rows: Vec<Value> = found.iter().map(|entry| row(&base, entry)).collect();

    Ok(Response::new(view(
        "insight::index",
        json!({
            "title": "Insight",
            "base": base,
            "refresh": refresh,
            "refresh_url": refresh_url(&request, &query, refresh),
            "rows": rows,
            "tabs": tabs,
            "filter": {
                "type": current,
                "tag": filter.tag.unwrap_or_default(),
                "status": filter.status.unwrap_or_default(),
                "slow": filter.slow,
            },
            "next_url": next,
        }),
    )))
}

/// `GET {INSIGHT_PATH}/entries/{entry}`: an entry, and its batch's timeline.
///
/// # Errors
///
/// Fails with `403` for visitors the gate keeps out, `404` for an unknown entry, and when reading
/// the entries fails.
pub async fn show(
    Params(uuid): Params<String>,
    insight: Inject<Insight>,
    gate: Inject<InsightGate>,
    request: Request,
) -> laravel::Result<Response> {
    authorize(&request, &gate).await?;
    let Some(entry) = entry::find(&uuid).await? else {
        return Err(laravel::abort(404));
    };
    let base = insight.config().base();
    let batch = entry::batch(&entry.batch_id).await?;
    let first = batch
        .iter()
        .map(|other| other.created_at)
        .min()
        .unwrap_or(entry.created_at);
    let timeline: Vec<Value> = batch
        .iter()
        .map(|other| {
            let offset = other.created_at.duration_since(first).as_secs_f64() * 1000.0;
            let mut row = row(&base, other);
            row["offset_ms"] = json!(format!("{offset:.2}"));
            row["current"] = json!(other.uuid == entry.uuid);
            row
        })
        .collect();
    let query = Query::of(&request);
    let refresh = query.get("refresh").as_deref() == Some("1");
    let content = serde_json::to_string_pretty(&entry.content()).unwrap_or_default();

    Ok(Response::new(view(
        "insight::show",
        json!({
            "title": label(&entry.kind),
            "base": base,
            "refresh": refresh,
            "refresh_url": refresh_url(&request, &query, refresh),
            "entry": row(&base, &entry),
            "content": content,
            "timeline": timeline,
        }),
    )))
}

/// The current page's URL with auto-refresh toggled.
fn refresh_url(request: &Request, query: &Query, refresh: bool) -> String {
    let toggled = query.with("refresh", (!refresh).then_some("1"));
    if toggled.is_empty() {
        request.path().to_owned()
    } else {
        format!("{}?{toggled}", request.path())
    }
}

/// An entry as the lists show it.
fn row(base: &str, entry: &Entry) -> Value {
    let content = entry.content();
    let (summary, detail) = describe(&entry.kind, &content);
    json!({
        "uuid": entry.uuid,
        "type": entry.kind,
        "summary": summary,
        "detail": detail,
        "tags": entry.tags(),
        "batch_id": entry.batch_id,
        "time": entry.created_at.strftime("%H:%M:%S").to_string(),
        "created_at": entry.created_at.to_string(),
        "url": format!("{base}/entries/{}", entry.uuid),
    })
}

/// The summary and detail lines of an entry.
fn describe(kind: &str, content: &Value) -> (String, String) {
    let text = |key: &str| match content.get(key) {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(value)) => value.clone(),
        Some(value) => value.to_string(),
    };
    let ms = |key: &str| {
        content
            .get(key)
            .and_then(Value::as_f64)
            .map(|ms| format!("{ms:.2} ms"))
            .unwrap_or_default()
    };
    match kind {
        types::REQUEST => (
            format!("{} {}", text("method"), text("uri")),
            format!("{} · {}", text("status"), ms("duration_ms")),
        ),
        types::QUERY => {
            let mut detail = ms("duration_ms");
            if content.get("slow") == Some(&Value::Bool(true)) {
                detail.push_str(" · slow");
            }
            if content.get("n_plus_one") == Some(&Value::Bool(true)) {
                detail.push_str(&format!(" · N+1 ({}×)", text("repeated")));
            }
            (text("sql"), detail)
        }
        types::EXCEPTION => (format!("{}: {}", text("class"), text("message")), text("location")),
        types::LOG => (text("message"), text("level")),
        types::JOB => (
            text("name"),
            format!(
                "{} · attempt {} · {}",
                text("outcome"),
                text("attempt"),
                text("duration_ms")
            ),
        ),
        types::MAIL => (text("id"), text("mailer")),
        types::NOTIFICATION => (format!("{} {}", text("channel"), text("sender")), text("id")),
        types::CLIENT_REQUEST => (
            format!("{} {}", text("method"), text("url")),
            format!("{}{} · {}", text("status"), text("error"), ms("duration_ms")),
        ),
        types::CACHE => (format!("{} {}", text("type"), text("key")), text("store")),
        types::SCHEDULE => (text("name"), format!("{} · {}", text("outcome"), ms("duration_ms"))),
        types::COMMAND => (
            text("name"),
            format!("exit {} · {}", text("exit_code"), ms("duration_ms")),
        ),
        _ => (kind.to_owned(), String::new()),
    }
}

/// A type's name for people.
fn label(kind: &str) -> &str {
    match kind {
        "" => "All",
        types::REQUEST => "Requests",
        types::QUERY => "Queries",
        types::EXCEPTION => "Exceptions",
        types::LOG => "Logs",
        types::JOB => "Jobs",
        types::MAIL => "Mail",
        types::NOTIFICATION => "Notifications",
        types::CLIENT_REQUEST => "HTTP Client",
        types::CACHE => "Cache",
        types::SCHEDULE => "Schedule",
        types::COMMAND => "Commands",
        other => other,
    }
}

/// A query string's pairs, in order.
#[derive(Debug, Default, Clone)]
struct Query(Vec<(String, String)>);

impl Query {
    fn of(request: &Request) -> Self {
        let query = request.uri().query().unwrap_or_default();
        Self(
            form_urlencoded::parse(query.as_bytes())
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect(),
        )
    }

    fn get(&self, key: &str) -> Option<String> {
        self.0
            .iter()
            .find(|(name, value)| name == key && !value.is_empty())
            .map(|(_, value)| value.clone())
    }

    fn set(&mut self, key: &str, value: Option<&str>) {
        self.0.retain(|(name, _)| name != key);
        if let Some(value) = value {
            self.0.push((key.to_owned(), value.to_owned()));
        }
    }

    fn with(&self, key: &str, value: Option<&str>) -> String {
        let mut copy = self.clone();
        copy.set(key, value);
        copy.encode()
    }

    fn encode(&self) -> String {
        form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&self.0)
            .finish()
    }
}
