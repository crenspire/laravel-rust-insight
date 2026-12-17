# Insight for Laravel Rust

<!-- crenspire:header -->
![Laravel Rust 0.4](https://img.shields.io/badge/Laravel%20Rust-0.4-ff2d20) ![Rust 1.99+](https://img.shields.io/badge/rust-1.99%2B-dea584) [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Also available for Laravel Go: [crenspire/laravel-go-insight](https://github.com/crenspire/laravel-go-insight).

<!-- crenspire:docs -->
**Documentation:** [crenspire.github.io/laravel-rust-insight](https://crenspire.github.io/laravel-rust-insight/)

A lightweight debug dashboard for [Laravel Rust](https://laravel.com/rust). Insight records what each request, queued job, console command, and scheduled task did (its queries, log lines, reported errors, cache operations, emails, SMS, and outgoing HTTP requests) and shows them on a few server-rendered pages, with a timeline per request.

> [!WARNING]
> Insight targets Laravel Rust 0.4, which is a beta. It may break with framework releases until Laravel Rust reaches 1.0.

It is the Rust counterpart of [`crenspire/insight`](https://github.com/crenspire/laravel-go-insight) for Laravel Go: same `insight_entries` table, same columns, same environment variables, same `insight:prune` command, so both stacks can share a database.

## Installation

```shell
cargo add crenspire-insight
```

Until the crate is published on crates.io, add it from GitHub instead:

```shell
cargo add crenspire-insight --git https://github.com/crenspire/laravel-rust-insight
```

```rust
use crenspire_insight::InsightServiceProvider;
use laravel::Application;

Application::configure().with_providers(|providers| {
    providers.add(InsightServiceProvider::new().allow_user(|user: &User| user.is_admin));
});
```

Then run `migrate`, which creates the `insight_entries` table (in every environment, so the schema stays the same where Insight is off).

## Configuration

| Variable | What it sets | Default |
| --- | --- | --- |
| `INSIGHT_ENABLED` | Records entries and serves the dashboard | on only when `APP_ENV=local` |
| `INSIGHT_PATH` | Where the dashboard is served | `/insight` |
| `INSIGHT_SAMPLE_RATE` | Share of requests, jobs, commands, and tasks recorded (0 to 1) | `1` |
| `INSIGHT_SLOW_QUERY_MS` | Queries at least this slow are tagged `slow` (`0` turns it off) | `100` |
| `INSIGHT_N_PLUS_ONE_THRESHOLD` | A select run this many times in one batch is tagged `n+1` (`0` turns it off) | `5` |
| `INSIGHT_LOG_LEVEL` | Lowest level of log lines recorded | `debug` |
| `INSIGHT_PRUNE_HOURS` | Hours of entries `insight:prune` keeps | `24` |
| `INSIGHT_SCHEDULE_PRUNE` | Runs `insight:prune` hourly on the scheduler | `false` |
| `INSIGHT_ASYNC` | Writes a request's entries in the background after its response | `true` |
| `INSIGHT_IGNORE_PATHS` | Request paths not recorded (`/health*` matches by prefix) | |
| `INSIGHT_IGNORE_COMMANDS` | Commands and tasks not recorded | `schedule:*,queue:*,migrate*,db:*,list,help,serve` |
| `INSIGHT_HIDDEN_PARAMETERS` | Extra payload fields to hide (fields containing `password`, `token`, or `secret` always are) | |
| `INSIGHT_REQUEST_WATCHER`, `INSIGHT_QUERY_WATCHER`, `INSIGHT_EXCEPTION_WATCHER`, `INSIGHT_LOG_WATCHER`, `INSIGHT_JOB_WATCHER`, `INSIGHT_MAIL_WATCHER`, `INSIGHT_NOTIFICATION_WATCHER`, `INSIGHT_CLIENT_REQUEST_WATCHER`, `INSIGHT_CACHE_WATCHER`, `INSIGHT_SCHEDULE_WATCHER`, `INSIGHT_COMMAND_WATCHER` | Turn each watcher off with `false` | `true` |

Change a setting in code with `config.section_mut::<InsightConfig>()` in `with_config`.

### Who may open the dashboard

Unless you define the gate, only requests in the `local` environment may. `InsightServiceProvider::new().allow_user(|user: &User| ...)` checks the authenticated user (the routes are in the `web` group, so your session guard authenticates them); `.allow(|request| ...)` checks anything else about the request.

## The dashboard

Visit `/insight`: the latest entries, a tab per type, and filters for a tag, a status (`500` or `5xx`), and slow queries. An entry's page shows its content and its batch's timeline (the request, then each query, log line, cache operation, and job, with milliseconds since the first). "Auto-refresh" reloads the page every five seconds without JavaScript. Override the views (`insight::layout`, `insight::index`, `insight::show`) in `resources/views/vendor/insight/`.

Read entries in code with `crenspire_insight::entries(&Filter { .. })`, `batch(id)`, and `find(uuid)`.

## How Insight hooks in

- A `tracing` layer (added with `app.logging().layer`) gives each `request`, `command`, `job`, and `scheduled_task` span a batch, and turns Laravel's own log lines into entries: `Cache hit`/`missed`/`key written`/`forgotten`, `Mail sent`, `SMS sent`, outgoing requests, `Job processed`, and `Command finished`. Other lines become log entries.
- `db::listen` (in `boot`) records each query, with its placeholders, its bindings' types (and values bound with `bind_visible`), and where it was built.
- `errors().report_all` records each reported error with its type, location, and causes.
- `Watch`, prepended to the global middleware, records each request's details and writes its batch.
- Listeners of `ScheduledTaskFinished` and `ScheduledTaskSkipped` record scheduled tasks.
- The `insight:flush` tick writes what is waiting every five seconds in servers and workers, and on shutdown.

## Pruning

```shell
cargo run -- insight:prune
cargo run -- insight:prune --hours=48
```

## Testing

Tests have no logger, so install Insight's layer yourself where a test needs queries or log lines, and turn `INSIGHT_ASYNC` off:

```rust
let insight = app.resolve::<crenspire_insight::Insight>().await;
let _guard = tracing::subscriber::set_default(tracing_subscriber::registry().with(insight.layer()));
```

Run the crate's tests with `cargo test`.

## Limitations

- **Dispatched jobs** have no event, so Insight records the attempts workers process. Jobs on the `sync` connection emit no `Job processed` line; their entries join the batch that ran them.
- **Notifications** other than email and SMS, and email recipients and subjects, aren't recorded.
- Query **binding values** are recorded only for values bound with `bind_visible`.
- Request bodies over 64 KiB or without a `Content-Length`, multipart bodies, and response bodies aren't recorded.
- The request's matched route is recorded only when the layer is installed.

## More packages

This package is one of crenspire's community packages for Laravel Rust. See them all at [github.com/crenspire](https://github.com/crenspire).

## License

MIT
