//! The package's settings.

use laravel::config::Section;
use laravel::config::app::Environment;

/// The package's settings, read from the same variables as the Laravel Go package.
///
/// | Variable | Field | Default |
/// | --- | --- | --- |
/// | `INSIGHT_ENABLED` | [`enabled`](Self::enabled) | on only when `APP_ENV=local` |
/// | `INSIGHT_PATH` | [`path`](Self::path) | `/insight` |
/// | `INSIGHT_SAMPLE_RATE` | [`sample_rate`](Self::sample_rate) | `1` |
/// | `INSIGHT_SLOW_QUERY_MS` | [`slow_query_ms`](Self::slow_query_ms) | `100` |
/// | `INSIGHT_N_PLUS_ONE_THRESHOLD` | [`n_plus_one_threshold`](Self::n_plus_one_threshold) | `5` |
/// | `INSIGHT_LOG_LEVEL` | [`log_level`](Self::log_level) | `debug` |
/// | `INSIGHT_PRUNE_HOURS` | [`prune_hours`](Self::prune_hours) | `24` |
/// | `INSIGHT_SCHEDULE_PRUNE` | [`schedule_prune`](Self::schedule_prune) | `false` |
/// | `INSIGHT_ASYNC` | [`asynchronous`](Self::asynchronous) | `true` |
/// | `INSIGHT_IGNORE_PATHS` | [`ignore_paths`](Self::ignore_paths) | none |
/// | `INSIGHT_IGNORE_COMMANDS` | [`ignore_commands`](Self::ignore_commands) | the scheduler's, queue's, and migrations' commands |
/// | `INSIGHT_HIDDEN_PARAMETERS` | [`hidden_parameters`](Self::hidden_parameters) | none besides the built-in ones |
/// | `INSIGHT_<NAME>_WATCHER` | one `bool` per watcher | `true` |
#[derive(Debug, Clone, Section)]
pub struct InsightConfig {
    /// Whether Insight records entries and serves its dashboard. Unset, it is on only while
    /// `APP_ENV` is `local`; see [`is_enabled`](Self::is_enabled).
    #[env("INSIGHT_ENABLED")]
    pub enabled: Option<bool>,
    /// Where the dashboard is served. Requests under it are never recorded.
    #[env("INSIGHT_PATH", default = "/insight")]
    pub path: String,
    /// The share of requests, jobs, commands, and tasks recorded, from 0 to 1.
    #[env("INSIGHT_SAMPLE_RATE", default = 1.0)]
    pub sample_rate: f64,
    /// Queries that take at least this many milliseconds are tagged `slow`; 0 turns it off.
    #[env("INSIGHT_SLOW_QUERY_MS", default = 100)]
    pub slow_query_ms: u64,
    /// A select that runs this many times in one batch is tagged `n+1`; 0 turns it off.
    #[env("INSIGHT_N_PLUS_ONE_THRESHOLD", default = 5)]
    pub n_plus_one_threshold: u32,
    /// The lowest level of the log lines recorded: `trace`, `debug`, `info`, `warn`, or `error`.
    #[env("INSIGHT_LOG_LEVEL", default = "debug")]
    pub log_level: String,
    /// How many hours of entries `insight:prune` keeps when it runs without `--hours`.
    #[env("INSIGHT_PRUNE_HOURS", default = 24)]
    pub prune_hours: u32,
    /// Whether `insight:prune` runs every hour on the scheduler.
    #[env("INSIGHT_SCHEDULE_PRUNE", default = false)]
    pub schedule_prune: bool,
    /// Whether a request's entries are written in the background after its response. Turn it off
    /// in tests, so the entries exist when the request returns.
    #[env("INSIGHT_ASYNC", default = true)]
    pub asynchronous: bool,
    /// Request paths not recorded; a path ending in `*` matches every path it starts.
    #[env("INSIGHT_IGNORE_PATHS", separator = ",")]
    pub ignore_paths: Vec<String>,
    /// Commands and scheduled tasks not recorded; a name ending in `*` matches by prefix. Unset, the
    /// scheduler's, queue's, and migrations' commands. Insight's own are never recorded.
    #[env("INSIGHT_IGNORE_COMMANDS", separator = ",")]
    pub ignore_commands: Vec<String>,
    /// Payload and query string fields hidden besides the built-in ones (`password`, `token`,
    /// `secret`, and any field whose name contains them, `_token`, `api_key`, `card_number`, `cvc`).
    #[env("INSIGHT_HIDDEN_PARAMETERS", separator = ",")]
    pub hidden_parameters: Vec<String>,
    /// Records incoming requests.
    #[env("INSIGHT_REQUEST_WATCHER", default = true)]
    pub requests: bool,
    /// Records database queries.
    #[env("INSIGHT_QUERY_WATCHER", default = true)]
    pub queries: bool,
    /// Records reported errors.
    #[env("INSIGHT_EXCEPTION_WATCHER", default = true)]
    pub exceptions: bool,
    /// Records log lines at or above `log_level`.
    #[env("INSIGHT_LOG_WATCHER", default = true)]
    pub logs: bool,
    /// Records processed job attempts.
    #[env("INSIGHT_JOB_WATCHER", default = true)]
    pub jobs: bool,
    /// Records sent emails.
    #[env("INSIGHT_MAIL_WATCHER", default = true)]
    pub mail: bool,
    /// Records sent SMS.
    #[env("INSIGHT_NOTIFICATION_WATCHER", default = true)]
    pub notifications: bool,
    /// Records outgoing HTTP requests.
    #[env("INSIGHT_CLIENT_REQUEST_WATCHER", default = true)]
    pub client_requests: bool,
    /// Records cache hits, misses, writes, and removals.
    #[env("INSIGHT_CACHE_WATCHER", default = true)]
    pub cache: bool,
    /// Records scheduled task runs.
    #[env("INSIGHT_SCHEDULE_WATCHER", default = true)]
    pub schedule: bool,
    /// Records console commands.
    #[env("INSIGHT_COMMAND_WATCHER", default = true)]
    pub commands: bool,
}

/// The commands ignored when `INSIGHT_IGNORE_COMMANDS` is unset.
pub(crate) const DEFAULT_IGNORED_COMMANDS: [&str; 7] =
    ["schedule:*", "queue:*", "migrate*", "db:*", "list", "help", "serve"];

impl InsightConfig {
    /// Whether Insight is on in an application running in `env`: `INSIGHT_ENABLED`, or else
    /// whether `env` is local.
    #[must_use]
    pub fn is_enabled(&self, env: &Environment) -> bool {
        self.enabled.unwrap_or(matches!(env, Environment::Local))
    }

    /// The dashboard's path, with one leading slash and no trailing one.
    #[must_use]
    pub fn base(&self) -> String {
        format!("/{}", self.path.trim_matches('/'))
    }

    /// The lowest [`tracing::Level`] of the log lines recorded.
    #[must_use]
    pub fn min_level(&self) -> tracing::Level {
        match self.log_level.trim().to_ascii_lowercase().as_str() {
            "trace" => tracing::Level::TRACE,
            "info" => tracing::Level::INFO,
            "warn" | "warning" => tracing::Level::WARN,
            "error" => tracing::Level::ERROR,
            _ => tracing::Level::DEBUG,
        }
    }

    /// Returns a description of each setting that can't work.
    #[must_use]
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.base() == "/" {
            problems.push("the dashboard can't be served at /: set INSIGHT_PATH to a path such as /insight".to_owned());
        }
        if !(0.0..=1.0).contains(&self.sample_rate) {
            problems.push(format!(
                "the sample rate {} isn't between 0 and 1: set INSIGHT_SAMPLE_RATE to a share such as 0.25",
                self.sample_rate
            ));
        }
        if self.n_plus_one_threshold == 1 {
            problems.push(
                "the N+1 threshold 1 would flag every query: set INSIGHT_N_PLUS_ONE_THRESHOLD to 2 or more, or 0 to turn the hint off"
                    .to_owned(),
            );
        }
        if self.prune_hours == 0 {
            problems.push("entries can't be kept for 0 hours: set INSIGHT_PRUNE_HOURS to 1 or more".to_owned());
        }
        if !["trace", "debug", "info", "warn", "warning", "error"]
            .contains(&self.log_level.trim().to_ascii_lowercase().as_str())
        {
            problems.push(format!(
                "the log level `{}` isn't trace, debug, info, warning, or error: set INSIGHT_LOG_LEVEL",
                self.log_level
            ));
        }
        problems
    }

    /// Whether the command or task named `name` isn't recorded.
    pub(crate) fn ignores_command(&self, name: &str) -> bool {
        let command = name.split_whitespace().next().unwrap_or(name);
        if command.starts_with("insight:") {
            return true;
        }
        if self.ignore_commands.is_empty() {
            return DEFAULT_IGNORED_COMMANDS.iter().any(|pattern| matches(command, pattern));
        }
        self.ignore_commands.iter().any(|pattern| matches(command, pattern))
    }

    /// Whether requests to `path` aren't recorded: the dashboard's, its assets', and `ignore_paths`.
    pub(crate) fn ignores_path(&self, path: &str) -> bool {
        let base = self.base();
        path == base
            || path.starts_with(&format!("{base}/"))
            || path.starts_with("/vendor/insight/")
            || self.ignore_paths.iter().any(|pattern| matches(path, pattern))
    }
}

/// Whether `name` matches `pattern`, where a pattern ending in `*` matches by prefix.
pub(crate) fn matches(name: &str, pattern: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == pattern,
    }
}
