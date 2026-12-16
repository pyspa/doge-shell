//! History command handler.

use crate::history::{CommandEvent, History, HistoryQuery, HistoryScope, HistoryStatusFilter};
use crate::shell::Shell;
use anyhow::{Context as _, Result};
use chrono::{Local, TimeZone};
use clap::Parser;
use dsh_types::Context;

/// Execute the `history` builtin command.
///
/// Displays the command history.
pub fn execute(shell: &mut Shell, ctx: &Context, argv: Vec<String>) -> Result<()> {
    if argv.get(1).map(String::as_str) == Some("record") {
        let mut history = shell
            .cmd_history
            .as_ref()
            .context("persistent history is unavailable")?
            .lock();
        return record_external_event(&mut history, &shell.environment, ctx, &argv[2..]);
    }
    let options = HistoryOptions::from_args(&argv[1..])?;

    if options.help {
        return print_help(ctx);
    }

    let query = options.query_at(
        crate::history::query_context(shell.session_id.clone()),
        Local::now().timestamp(),
    );

    if let Some(history) = &shell.cmd_history {
        let mut history = history.lock();
        let result = write_query(&mut history, ctx, &options, &query);
        if result.is_ok() {
            history.reset_index();
        }
        return result;
    }

    let mut history = if shell.allow_saved_history_query {
        History::open_saved()?
    } else {
        History::new()
    };
    write_query(&mut history, ctx, &options, &query)
}

fn write_query(
    history: &mut History,
    ctx: &Context,
    options: &HistoryOptions,
    query: &HistoryQuery,
) -> Result<()> {
    if let Some(author) = options.author.as_deref() {
        let events = history.search_command_events(Some(author), query)?;
        if options.json {
            ctx.write_stdout(&serde_json::to_string(&events)?)?;
        } else {
            for event in events {
                ctx.write_stdout(&format_event(&event))?;
            }
        }
        return Ok(());
    }

    let entries = history
        .search_all_entries(query)
        .context("cannot read saved history")?;
    if options.json {
        ctx.write_stdout(&serde_json::to_string(&entries)?)?;
    } else {
        for item in entries {
            if options.verbose || options.has_filters() {
                ctx.write_stdout(&format_entry(&item))?;
            } else {
                ctx.write_stdout(&item.entry)?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Parser)]
#[command(
    name = "history",
    no_binary_name = true,
    disable_help_flag = true,
    args_override_self = true
)]
struct HistoryOptions {
    #[arg(short, long)]
    help: bool,
    #[arg(short, long)]
    verbose: bool,
    #[arg(short, long, conflicts_with = "words")]
    query: Option<String>,
    words: Vec<String>,
    #[arg(short, long, value_parser = parse_scope, default_value = "global")]
    scope: HistoryScope,
    #[arg(long, value_parser = parse_status, default_value = "any")]
    status: HistoryStatusFilter,
    #[arg(long, value_parser = parse_since)]
    since: Option<i64>,
    #[arg(long)]
    exit: Option<u8>,
    #[arg(long = "slow")]
    min_duration_ms: Option<u64>,
    #[arg(short = 'n', long, default_value_t = 200)]
    limit: usize,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    author: Option<String>,
}

impl HistoryOptions {
    fn from_args(args: &[String]) -> Result<Self> {
        let mut options = Self::try_parse_from(args)?;
        if !options.words.is_empty() {
            options.query = Some(options.words.join(" "));
        }
        Ok(options)
    }

    fn query_at(&self, context: HistoryQuery, now: i64) -> HistoryQuery {
        HistoryQuery {
            text: self.query.clone(),
            scope: self.scope,
            status: self.status,
            time_range: self.since.map(|seconds| now.saturating_sub(seconds)..=now),
            exit_code: self.exit.map(i32::from),
            min_duration_ms: self.min_duration_ms,
            limit: Some(self.limit.max(1)),
            ..context
        }
    }

    fn has_filters(&self) -> bool {
        self.query.is_some()
            || self.scope != HistoryScope::Global
            || self.status != HistoryStatusFilter::Any
            || self.since.is_some()
            || self.exit.is_some()
            || self.min_duration_ms.is_some()
    }
}

fn record_external_event(
    history: &mut crate::history::History,
    environment: &std::sync::Arc<parking_lot::RwLock<crate::environment::Environment>>,
    ctx: &Context,
    args: &[String],
) -> Result<()> {
    let payload = match args {
        [flag, payload] if flag == "--json" => payload,
        [value] if value.starts_with("--json=") => value.trim_start_matches("--json="),
        _ => anyhow::bail!("Usage: history record --json '<event-json>'"),
    };
    let mut event: CommandEvent = serde_json::from_str(payload)?;
    if event.command.trim().is_empty() || event.author.trim().is_empty() {
        anyhow::bail!("history record requires non-empty command and author");
    }
    let env = environment.read();
    let Some(command) = env
        .policy_state
        .secret_manager
        .process_for_history(&event.command)
    else {
        ctx.write_stdout("{\"recorded\":false,\"reason\":\"secret-filter\"}")?;
        return Ok(());
    };
    event.command = command;
    event.output = event
        .output
        .as_deref()
        .map(|output| env.policy_state.secret_manager.redact_command(output));
    drop(env);
    history.record_external_event(event)?;
    ctx.write_stdout("{\"recorded\":true}")?;
    Ok(())
}

fn parse_since(value: &str) -> Result<i64, String> {
    const EXPECTED: &str = "expected a positive duration in s, m, h or d (e.g. 2h)";
    let (digits, unit) = value
        .split_at_checked(value.len().saturating_sub(1))
        .ok_or(EXPECTED)?;
    let multiplier = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(EXPECTED.into()),
    };
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(EXPECTED.into());
    }
    digits
        .parse::<i64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .filter(|&seconds| seconds > 0)
        .ok_or_else(|| EXPECTED.into())
}

fn parse_scope(value: &str) -> Result<HistoryScope, String> {
    match value {
        "global" => Ok(HistoryScope::Global),
        "session" => Ok(HistoryScope::Session),
        "cwd" => Ok(HistoryScope::Cwd),
        "project" => Ok(HistoryScope::Project),
        _ => Err("expected global, session, cwd, or project".into()),
    }
}

fn parse_status(value: &str) -> Result<HistoryStatusFilter, String> {
    match value {
        "any" => Ok(HistoryStatusFilter::Any),
        "success" => Ok(HistoryStatusFilter::Success),
        "failure" | "failed" => Ok(HistoryStatusFilter::Failure),
        _ => Err("expected any, success, or failure".into()),
    }
}

fn format_entry(entry: &crate::history::Entry) -> String {
    let timestamp = Local
        .timestamp_opt(entry.when, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "-".to_string());
    let status = match entry.exit_code {
        Some(0) => "ok".to_string(),
        Some(code) => format!("err:{code}"),
        None => "-".to_string(),
    };
    let duration = entry
        .duration_ms
        .map(|ms| format!("{ms}ms"))
        .unwrap_or_else(|| "-".to_string());
    let cwd = entry.cwd.as_deref().unwrap_or("-");
    format!("{timestamp}\t{status}\t{duration}\t{cwd}\t{}", entry.entry)
}

fn format_event(event: &CommandEvent) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}",
        event.started_at,
        event.author,
        event
            .exit_code
            .map_or_else(|| "-".to_string(), |code| code.to_string()),
        event.cwd.as_deref().unwrap_or("-"),
        event.command
    )
}

fn print_help(ctx: &Context) -> Result<()> {
    ctx.write_stdout(help_text())?;
    Ok(())
}

fn help_text() -> &'static str {
    concat!(
        "Usage: history [query] [OPTIONS]\n",
        "\n",
        "Search and filter command history.\n",
        "\n",
        "Options:\n",
        "  -q, --query <text>              Match command text explicitly\n",
        "  -s, --scope <global|session|cwd|project>\n",
        "                                 Restrict search scope\n",
        "      --status <any|success|failure>\n",
        "                                 Filter by exit status\n",
        "      --since <duration>         Last N seconds/minutes/hours/days (e.g. 2h)\n",
        "      --exit <0..255>            Match a known exit code exactly\n",
        "      --slow <ms>                Show commands with duration >= ms\n",
        "  -n, --limit <n>                Limit result count (default: 200, minimum: 1)\n",
        "  -v, --verbose                  Show timestamp, status, duration, and cwd\n",
        "      --author <human|dsh-ai|agent|all>\n",
        "                                 Search ledger executions (default: latest per command)\n",
        "      --json                     Emit one JSON value without decoration\n",
        "  -h, --help                     Show this help message\n",
        "\n",
        "Search words form one phrase. Use -- before a phrase beginning with a dash.\n",
        "\n",
        "Examples:\n",
        "  history cargo\n",
        "  history --status failure\n",
        "  history --since 2h --exit 101 --scope project cargo\n",
        "  history --scope project --slow 1000 -v\n",
        "  history --author human --json\n",
        "  history record --json '{\"command\":\"cargo test\",...}'\n",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_text_lists_filters_and_examples() {
        let help = help_text();
        assert!(help.contains("Usage: history"));
        assert!(help.contains("--scope"));
        assert!(help.contains("--status"));
        assert!(help.contains("--slow"));
        assert!(help.contains("--since"));
        assert!(help.contains("--exit"));
        assert!(help.contains("--limit"));
        assert!(help.contains("--verbose"));
        assert!(help.contains("history cargo"));
        assert!(help.contains("history --status failure"));
    }

    #[test]
    fn since_and_exit_use_one_fixed_clock_and_the_project_context() -> Result<()> {
        // Both write_batch and query_context resolve the process cwd.
        let _guard = crate::test_env_lock();
        let options = HistoryOptions::from_args(
            &"--since 2h --exit 101 --scope project cargo"
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )?;
        let now = 1_800_000_000;
        let mut history = History::new();
        for (name, offset, code) in [
            ("cargo old", -7201, Some(101)),
            ("cargo boundary", -7200, Some(101)),
            ("cargo unknown", -5, None),
            ("cargo failed", -4, Some(1)),
            ("make", -2, Some(101)),
            ("cargo now", 0, Some(101)),
            ("cargo future", 1, Some(101)),
        ] {
            history.write_batch(vec![(name.into(), now + offset)])?;
            history.record_outcome(
                name,
                crate::history::HistoryMetadata {
                    exit_code: code,
                    ..Default::default()
                },
            )?;
        }
        let mut query = options.query_at(crate::history::query_context("fixture".into()), now);
        let rows = history.search_all_entries(&query)?;
        assert_eq!(
            rows.iter().map(|e| e.entry.as_str()).collect::<Vec<_>>(),
            ["cargo now", "cargo boundary"]
        );
        query.current_project = Some("different project".into());
        assert!(history.search_all_entries(&query)?.is_empty());
        Ok(())
    }

    #[test]
    fn options_parse_json_and_author_filter() {
        let options = HistoryOptions::from_args(&[
            "--author".to_string(),
            "agent-x".to_string(),
            "--json".to_string(),
        ])
        .unwrap();
        assert_eq!(options.author.as_deref(), Some("agent-x"));
        assert!(options.json);
    }

    #[test]
    fn json_without_initialized_history_is_an_empty_array() {
        let environment = crate::environment::Environment::new();
        let mut shell = crate::shell::Shell::new(environment);
        assert!(shell.cmd_history.is_none());
        let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), false);
        let observer = dsh_types::observed_output::ObservedOutput::shared(4096);
        ctx.output_observer = Some(observer.clone());

        execute(
            &mut shell,
            &ctx,
            vec!["history".to_string(), "--json".to_string()],
        )
        .unwrap();

        assert_eq!(observer.lock().unwrap().snapshot().stdout, "[]\n");
    }

    #[test]
    fn external_record_requires_a_connected_database() {
        let mut history = crate::history::History::new_for_startup();
        let env = crate::environment::Environment::new();
        let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), false);
        let observer = dsh_types::observed_output::ObservedOutput::shared(4096);
        ctx.output_observer = Some(observer.clone());
        let args = [
            "--json".into(),
            r#"{"command":"ls","author":"external","started_at":1}"#.into(),
        ];
        for _ in 0..2 {
            let error = record_external_event(&mut history, &env, &ctx, &args).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("persistent history is unavailable")
            );
            assert!(observer.lock().unwrap().snapshot().stdout.is_empty());
            history.end_startup_initialization();
        }
    }

    #[test]
    fn external_json_record_preserves_author_and_uses_event_schema() {
        let dir = tempfile::tempdir().unwrap();
        let mut history = crate::history::History::new();
        history.db = Some(crate::db::Db::new(dir.path().join("history.db")).unwrap());
        let environment = crate::environment::Environment::new();
        let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), false);
        let observer = dsh_types::observed_output::ObservedOutput::shared(4096);
        ctx.output_observer = Some(observer);
        let payload = serde_json::json!({
            "command": "cargo test",
            "cwd": "/repo",
            "started_at": chrono::Utc::now().timestamp(),
            "duration_ms": 42,
            "exit_code": 0,
            "session": "external-session",
            "host": "external-host",
            "author": "agent-x",
            "output": "API_KEY=secret"
        })
        .to_string();
        record_external_event(
            &mut history,
            &environment,
            &ctx,
            &["--json".to_string(), payload],
        )
        .unwrap();
        let event = history
            .command_events(Some("agent-x"), 1)
            .unwrap()
            .remove(0);
        assert_eq!(event.command, "cargo test");
        assert_eq!(event.session_id.as_deref(), Some("external-session"));
        assert_eq!(event.hostname.as_deref(), Some("external-host"));
        let output = event.output.unwrap();
        assert!(output.contains("***"));
        assert!(!output.contains("secret"));
    }
}

#[cfg(test)]
mod author_tests;
