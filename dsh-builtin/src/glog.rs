//! Interactive Git history with separate viewing and checkout actions.

use super::ShellProxy;
use crate::interactive_input;
use crate::runtime_spawn::duplicate_fd;
use dsh_types::ansi::strip_ansi;
use dsh_types::{Context, ExitStatus};
use std::io::Write;
use std::process::{Command, Stdio};

pub(crate) const USAGE: &str =
    "Usage: glog [--show] [-n N | --number N] [-a | --all] [--no-graph] [--oneline]
Select a commit with sk, fzf or a number. --show displays its diff with
git show. Without --show, confirm before checking out the commit.";

pub fn description() -> &'static str {
    "Select a Git commit to view or check out"
}

pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    if argv[1..]
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help"))
    {
        let _ = ctx.write_stdout(USAGE);
        return ExitStatus::ExitedWith(0);
    }
    // One immutable runtime for the whole interactive session.
    let runtime = match proxy.command_runtime_snapshot() {
        Ok(runtime) => runtime,
        Err(e) => {
            ctx.write_stderr(&format!("glog: failed to snapshot runtime: {e}"))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };
    // Check if we're in a git repository
    if !is_git_repository(&runtime) {
        ctx.write_stderr("glog: not a git repository").ok();
        return ExitStatus::ExitedWith(1);
    }

    // Parse command line arguments
    let options = parse_arguments(&argv);

    // Get git log entries
    let log_entries = match get_git_log(&runtime, &options) {
        Ok(entries) => entries,
        Err(err) => {
            ctx.write_stderr(&format!("glog: failed to get git log: {err}"))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };

    if log_entries.is_empty() {
        ctx.write_stderr("glog: no commits found").ok();
        return ExitStatus::ExitedWith(1);
    }

    // Interactive commit selection
    if let Some(selected_line) =
        interactive_commit_selection(ctx, &runtime, &log_entries, options.show)
    {
        // Extract commit hash from selected line
        if let Some(commit_hash) = extract_commit_hash(&selected_line) {
            if options.show {
                show_commit(ctx, &runtime, &commit_hash)
            } else {
                checkout_commit(ctx, &runtime, &commit_hash)
            }
        } else {
            ctx.write_stderr("glog: failed to extract commit hash from selection")
                .ok();
            ExitStatus::ExitedWith(1)
        }
    } else {
        // User cancelled selection
        ExitStatus::ExitedWith(0)
    }
}

/// Configuration options for git log display
#[derive(Debug, Clone)]
struct LogOptions {
    /// Number of commits to show (default: 50)
    limit: usize,
    /// Show graph (default: true)
    graph: bool,
    /// Show all branches (default: false)
    all_branches: bool,
    /// Oneline format (default: false)
    oneline: bool,
    show: bool,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            limit: 50,
            graph: true,
            all_branches: false,
            oneline: false,
            show: false,
        }
    }
}

/// Parse command line arguments to configure log options
fn parse_arguments(argv: &[String]) -> LogOptions {
    let mut options = LogOptions::default();
    let mut i = 1;

    while i < argv.len() {
        match argv[i].as_str() {
            "-n" | "--number" => {
                if i + 1 < argv.len()
                    && let Ok(limit) = argv[i + 1].parse::<usize>()
                {
                    options.limit = limit;
                    i += 1;
                }
            }
            "--no-graph" => {
                options.graph = false;
            }
            "-a" | "--all" => {
                options.all_branches = true;
            }
            "--show" => options.show = true,
            "--oneline" => {
                options.oneline = true;
            }
            _ => {
                // Ignore unknown arguments
            }
        }
        i += 1;
    }

    options
}

/// Check if current directory is within a git repository
fn is_git_repository(runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot) -> bool {
    runtime
        .std_command("git")
        .and_then(|mut command| {
            command
                .args(["rev-parse", "--git-dir"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()
        })
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Get formatted git log entries
fn get_git_log(
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    options: &LogOptions,
) -> Result<Vec<String>, String> {
    let mut args = vec!["log"];
    if options.show {
        // Keep the hash recognizable even with a shorter core.abbrev setting.
        args.push("--abbrev=7");
    }

    // Add limit
    let limit_str = format!("{}", options.limit);
    args.push("-n");
    args.push(&limit_str);

    // Configure format based on options
    if options.oneline {
        args.push("--oneline");
        if options.graph {
            args.push("--graph");
        }
    } else {
        // Custom format for better readability
        args.push(
            "--pretty=format:%C(yellow)%h%C(reset) %C(blue)%ad%C(reset) %C(green)%an%C(reset) %s",
        );
        args.push("--date=short");
        if options.graph {
            args.push("--graph");
        }
    }

    // Add all branches if requested
    if options.all_branches {
        args.push("--all");
    }

    let output = runtime
        .std_command("git")
        .ok_or_else(|| "command not found: git".to_string())?
        .args(&args)
        .output()
        .map_err(|e| format!("failed to execute git: {e}"))?;

    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(error.trim().to_string());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let entries: Vec<String> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        // Git draws merges across extra lines. Only commits can be shown,
        // and both the picker and the numbered fallback need the same list.
        .filter(|line| !options.show || extract_commit_hash(line).is_some())
        .map(str::to_owned)
        .collect();

    Ok(entries)
}

/// Interactive commit selection using skim or fzf
fn interactive_commit_selection(
    ctx: &Context,
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    log_entries: &[String],
    show: bool,
) -> Option<String> {
    let log_content = log_entries.join("\n");

    if ctx.interactive {
        for program in ["sk", "fzf"] {
            match run_selector(
                runtime,
                program,
                &log_content,
                selector_spawn_config(ctx),
                show,
            ) {
                SelectorResult::Selected(line) => return Some(line),
                SelectorResult::Cancelled => return None,
                SelectorResult::Unavailable => {}
            }
        }
    }

    // Final fallback to simple numbered selection
    numbered_commit_selection(ctx, log_entries, show)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectorStream {
    Piped,
    Inherit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SelectorSpawnConfig {
    stdin: SelectorStream,
    stdout: SelectorStream,
    stderr: SelectorStream,
}

fn selector_spawn_config(ctx: &Context) -> SelectorSpawnConfig {
    SelectorSpawnConfig {
        stdin: SelectorStream::Piped,
        stdout: SelectorStream::Piped,
        stderr: if ctx.interactive {
            SelectorStream::Inherit
        } else {
            SelectorStream::Piped
        },
    }
}

fn apply_selector_stdio(command: &mut Command, config: SelectorSpawnConfig) {
    command.stdin(selector_stdio(config.stdin));
    command.stdout(selector_stdio(config.stdout));
    command.stderr(selector_stdio(config.stderr));
}

fn selector_stdio(stream: SelectorStream) -> Stdio {
    match stream {
        SelectorStream::Piped => Stdio::piped(),
        SelectorStream::Inherit => Stdio::inherit(),
    }
}

enum SelectorResult {
    Selected(String),
    Cancelled,
    Unavailable,
}

fn run_selector(
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    program: &str,
    log_content: &str,
    config: SelectorSpawnConfig,
    show: bool,
) -> SelectorResult {
    // Resolved through the logical runtime; stdio stays interactive per
    // the caller's config, and the child sees the exported environment.
    let Some(mut command) = runtime.std_command(program) else {
        return SelectorResult::Unavailable;
    };
    command.args(selector_args(show));
    apply_selector_stdio(&mut command, config);

    let Ok(mut child) = command.spawn() else {
        return SelectorResult::Unavailable;
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(log_content.as_bytes());
        drop(stdin);
    }

    let Ok(output) = child.wait_with_output() else {
        return SelectorResult::Unavailable;
    };

    if output.status.success() {
        let selected = String::from_utf8_lossy(&output.stdout);
        let trimmed = selected.trim();
        if trimmed.is_empty() {
            SelectorResult::Unavailable
        } else {
            SelectorResult::Selected(trimmed.to_string())
        }
    } else if selector_status_is_cancelled(&output.status) {
        SelectorResult::Cancelled
    } else {
        SelectorResult::Unavailable
    }
}

fn selector_args(show: bool) -> [&'static str; 14] {
    [
        "--ansi",
        "--reverse",
        "--preview",
        r#"echo {} | sed 's/\x1b\[[0-9;]*[a-zA-Z]//g' | sed 's/^[*|\\/ -]*//' | awk '{print $1}' | xargs -I {} sh -c 'git show --color=always --format=fuller "$1" 2>/dev/null || echo "Error: Invalid commit hash"' _ {}"#,
        "--preview-window",
        "right:60%",
        "--header",
        if show {
            "Select commit to show (ESC/Ctrl+C/Ctrl+G to cancel)"
        } else {
            "Select commit to checkout (ESC/Ctrl+C/Ctrl+G to cancel)"
        },
        "--bind",
        "ctrl-c:abort",
        "--bind",
        "ctrl-g:abort",
        "--bind",
        "esc:abort",
    ]
}

fn selector_status_is_cancelled(status: &std::process::ExitStatus) -> bool {
    match status.code() {
        Some(130 | 1) => true,
        Some(_) => false,
        None => true,
    }
}

/// Extract commit hash from a git log line
fn extract_commit_hash(log_line: &str) -> Option<String> {
    // Remove ANSI color codes and graph characters
    let cleaned = strip_ansi(log_line);

    // Find the first word that looks like a commit hash (7+ hex characters)
    for word in cleaned.split_whitespace() {
        let word = word.trim_start_matches(['*', '|', '\\', '/', '-', ' ']);
        if word.len() >= 7 && word.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(word.to_string());
        }
    }

    None
}

/// Fallback numbered selection when interactive tools are not available
fn numbered_commit_selection(ctx: &Context, log_entries: &[String], show: bool) -> Option<String> {
    // Keep stdout available for the selected diff, including in a pipeline.
    let output = if show {
        Context::write_stderr
    } else {
        Context::write_stdout
    };
    output(
        ctx,
        "Interactive tools not available. Select commit by number:",
    )
    .ok()?;
    for (i, entry) in log_entries.iter().enumerate() {
        output(ctx, &format!("  {}: {}", i + 1, strip_ansi(entry))).ok()?;
    }
    output(
        ctx,
        "Enter commit number (or 'q' to quit, Ctrl+C to cancel): ",
    )
    .ok()?;

    let mut input = String::new();
    interactive_input::read_line(ctx, &mut input).ok()?;

    let input = input.trim();

    if input == "q" || input == "quit" {
        return None;
    }

    if let Ok(num) = input.parse::<usize>()
        && num > 0
        && num <= log_entries.len()
    {
        return Some(log_entries[num - 1].clone());
    }

    let _ = output(ctx, "Invalid selection");
    None
}

fn show_commit(
    ctx: &Context,
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    hash: &str,
) -> ExitStatus {
    let result = runtime
        .std_command("git")
        .ok_or_else(|| std::io::Error::other("command not found: git"))
        .and_then(|mut git| {
            git.args(["show", hash, "--"])
                .stdout(duplicate_fd(ctx.outfile)?)
                .stderr(duplicate_fd(ctx.errfile)?)
                .status()
        });
    match result {
        Ok(status) => ExitStatus::ExitedWith(status.code().unwrap_or(1)),
        Err(error) => {
            let _ = ctx.write_stderr(&format!("glog: failed to run git show: {error}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Checkout to a specific commit (detached HEAD)
fn checkout_commit(
    ctx: &Context,
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    commit_hash: &str,
) -> ExitStatus {
    // Warn user about detached HEAD state
    ctx.write_stdout(&format!(
        "⚠️  Checking out commit {commit_hash} will put you in 'detached HEAD' state."
    ))
    .ok();
    ctx.write_stdout("You can look around, make experimental changes and commit them,")
        .ok();
    ctx.write_stdout("and you can discard any commits you make in this state without")
        .ok();
    ctx.write_stdout("impacting any branches by performing another checkout.")
        .ok();
    ctx.write_stdout("").ok();

    // Ask for confirmation
    ctx.write_stdout("Do you want to proceed? (y/N): ").ok();

    let mut input = String::new();
    if interactive_input::read_line(ctx, &mut input).is_err() {
        ctx.write_stderr("glog: failed to read input").ok();
        return ExitStatus::ExitedWith(1);
    }

    let input = input.trim().to_lowercase();
    if input != "y" && input != "yes" {
        ctx.write_stdout("Checkout cancelled.").ok();
        return ExitStatus::ExitedWith(0);
    }

    // Perform the checkout
    let output = runtime
        .std_command("git")
        .ok_or_else(|| std::io::Error::other("command not found: git"))
        .and_then(|mut command| command.args(["checkout", commit_hash]).output());

    match output {
        Ok(result) => {
            if result.status.success() {
                let stdout = String::from_utf8_lossy(&result.stdout);
                if !stdout.trim().is_empty() {
                    ctx.write_stdout(&stdout).ok();
                }
                ctx.write_stdout(&format!("✓ Successfully checked out commit {commit_hash}"))
                    .ok();
                ctx.write_stdout("💡 To return to a branch, use: git checkout <branch_name>")
                    .ok();
                ExitStatus::ExitedWith(0)
            } else {
                let error = String::from_utf8_lossy(&result.stderr);
                ctx.write_stderr(&format!("glog: {}", error.trim())).ok();
                ExitStatus::ExitedWith(1)
            }
        }
        Err(err) => {
            ctx.write_stderr(&format!("glog: failed to execute git: {err}"))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::unistd::Pid;

    fn test_context(interactive: bool) -> Context {
        let mut ctx = Context::new_safe(Pid::from_raw(1), Pid::from_raw(1), true);
        ctx.interactive = interactive;
        ctx
    }

    #[test]
    fn test_parse_arguments() {
        // Default options
        let argv = vec!["glog".to_string()];
        let options = parse_arguments(&argv);
        assert_eq!(options.limit, 50);
        assert!(options.graph);
        assert!(!options.all_branches);
        assert!(!options.oneline);

        // Custom limit
        let argv = vec!["glog".to_string(), "-n".to_string(), "20".to_string()];
        let options = parse_arguments(&argv);
        assert_eq!(options.limit, 20);

        // Multiple options
        let argv = vec![
            "glog".to_string(),
            "--no-graph".to_string(),
            "-a".to_string(),
            "--oneline".to_string(),
        ];
        let options = parse_arguments(&argv);
        assert!(!options.graph);
        assert!(options.all_branches);
        assert!(options.oneline);
    }

    #[test]
    fn test_extract_commit_hash() {
        // Test with colored output
        let line = "\x1b[33ma1b2c3d\x1b[0m 2023-12-01 Author Name Commit message";
        assert_eq!(extract_commit_hash(line), Some("a1b2c3d".to_string()));

        // Test with graph characters
        let line = "* | \\ a1b2c3d 2023-12-01 Author Name Commit message";
        assert_eq!(extract_commit_hash(line), Some("a1b2c3d".to_string()));

        // Test oneline format
        let line = "a1b2c3d Commit message";
        assert_eq!(extract_commit_hash(line), Some("a1b2c3d".to_string()));

        // Test invalid line
        let line = "No commit hash here";
        assert_eq!(extract_commit_hash(line), None);
    }

    #[test]
    fn selector_spawn_config_displays_tui_on_stderr_when_interactive() {
        let config = selector_spawn_config(&test_context(true));
        assert_eq!(config.stdin, SelectorStream::Piped);
        assert_eq!(config.stdout, SelectorStream::Piped);
        assert_eq!(config.stderr, SelectorStream::Inherit);
    }

    #[test]
    fn selector_spawn_config_does_not_require_tui_stderr_when_noninteractive() {
        let config = selector_spawn_config(&test_context(false));
        assert_eq!(config.stdin, SelectorStream::Piped);
        assert_eq!(config.stdout, SelectorStream::Piped);
        assert_eq!(config.stderr, SelectorStream::Piped);
    }

    #[test]
    fn test_is_git_repository() {
        // This test will depend on the test environment
        let runtime = dsh_types::process_runtime::CommandRuntimeSnapshot::new(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
            std::collections::HashMap::new(),
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/")),
        );
        let _result = is_git_repository(&runtime);
        // Environment-dependent; ensure function is callable without panic
        // No assertion on value to keep test stable across environments
    }
}
