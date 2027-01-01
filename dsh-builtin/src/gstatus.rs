//! Summarize all rrc repositories against local Git tracking refs without fetching.

use crate::{ShellProxy, repository_picker};
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use serde::Serialize;
use tabled::{builder::Builder, settings::Style};

pub(crate) const USAGE: &str = "Usage: gstatus [--json]
       gstatus -h | --help
Report local changes and commits ahead of or behind the upstream for each
repository in rrc list. No fetch is performed. A dash means no comparison.";

pub(crate) fn description() -> &'static str {
    "Show Git changes and upstream counts across local repositories"
}

#[derive(Default, Serialize)]
struct Status {
    branch: String,
    upstream: Option<String>,
    ahead: Option<u64>,
    behind: Option<u64>,
    staged: usize,
    unstaged: usize,
    untracked: usize,
    conflicts: usize,
}

impl Status {
    fn changes(&self) -> String {
        let parts: Vec<_> = [
            ("staged", self.staged),
            ("unstaged", self.unstaged),
            ("untracked", self.untracked),
            ("conflicts", self.conflicts),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(label, n)| format!("{label}={n}"))
        .collect();
        if parts.is_empty() {
            "clean".into()
        } else {
            parts.join(" ")
        }
    }
}

#[derive(Serialize)]
struct Repository {
    path: String,
    #[serde(flatten)]
    result: Outcome,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Outcome {
    Status(Status),
    Error { error: String },
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("gstatus: {err:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    let json = match args {
        [] => false,
        [arg] if arg == "--json" => true,
        [arg] if arg == "-h" || arg == "--help" => return ctx.write_stdout(USAGE),
        _ => anyhow::bail!("{USAGE}"),
    };
    let mut paths = repository_picker::list(proxy)?;
    paths.sort_unstable();
    let runtime = proxy.command_runtime_snapshot()?;
    let mut errors = 0;
    let mut rows = Vec::with_capacity(paths.len());
    for path in paths {
        let result = match inspect(&runtime, &path) {
            Ok(status) => Outcome::Status(status),
            Err(err) => {
                errors += 1;
                Outcome::Error {
                    error: format!("{err:#}"),
                }
            }
        };
        rows.push(Repository { path, result });
    }
    if json {
        ctx.write_stdout(&serde_json::to_string(&rows)?)?;
    } else if rows.is_empty() {
        ctx.write_stdout("No repositories found.")?;
    } else {
        ctx.write_stdout(&table(&rows))?;
    }
    ensure!(
        errors == 0,
        "failed to inspect {errors} of {} repositories",
        rows.len()
    );
    Ok(())
}

fn table(rows: &[Repository]) -> String {
    let mut table = Builder::default();
    table.push_record(["BRANCH", "AHEAD", "BEHIND", "CHANGES", "REPOSITORY"]);
    let count = |n: Option<u64>| n.map_or_else(|| "-".to_owned(), |n| n.to_string());
    for row in rows {
        match &row.result {
            Outcome::Status(s) => table.push_record([
                &s.branch,
                &count(s.ahead),
                &count(s.behind),
                &s.changes(),
                &row.path,
            ]),
            Outcome::Error { error } => table.push_record([
                "-",
                "-",
                "-",
                &format!("error: {}", error.escape_debug()),
                &row.path,
            ]),
        }
    }
    table.build().with(Style::blank()).to_string()
}

fn inspect(runtime: &CommandRuntimeSnapshot, path: &str) -> Result<Status> {
    // Do not accidentally report an ancestor repository for a stale entry.
    ensure!(
        runtime.current_dir().join(path).join(".git").exists(),
        "missing .git"
    );
    let output = runtime
        .std_command("git")
        .context("command not found: git")?
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-optional-locks",
            "-C",
            path,
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain=v2",
            "--branch",
            "--ahead-behind",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ])
        .output()
        .context("cannot run git status")?;
    ensure!(
        output.status.success(),
        "git status failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    parse(&output.stdout)
}

// Without -z, porcelain v2 quotes embedded newlines and keeps renames on one
// line. Only the record prefix matters, including for non-UTF-8 filenames.
fn parse(stdout: &[u8]) -> Result<Status> {
    let mut status = Status::default();
    for line in String::from_utf8_lossy(stdout).lines() {
        if let Some(branch) = line.strip_prefix("# branch.head ") {
            status.branch = branch.to_owned();
        } else if let Some(upstream) = line.strip_prefix("# branch.upstream ") {
            status.upstream = Some(upstream.to_owned());
        } else if let Some(counts) = line.strip_prefix("# branch.ab +") {
            let (ahead, behind) = counts.split_once(" -").context("invalid upstream counts")?;
            status.ahead = Some(ahead.parse()?);
            status.behind = Some(behind.parse()?);
        } else {
            match line.as_bytes() {
                [b'1' | b'2', b' ', x, y, b' ', ..] => {
                    status.staged += usize::from(*x != b'.');
                    status.unstaged += usize::from(*y != b'.');
                }
                [b'?', b' ', ..] => status.untracked += 1,
                [b'u', b' ', ..] => status.conflicts += 1,
                [b'#' | b'!', b' ', ..] => {}
                _ => anyhow::bail!("invalid git status record"),
            }
        }
    }
    ensure!(
        !status.branch.is_empty() && !status.branch.chars().any(char::is_control),
        "invalid git branch header"
    );
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_without_comparison_is_not_zero_ahead() {
        for head in ["main", "(detached)"] {
            let s = parse(format!("# branch.head {head}\n").as_bytes()).unwrap();
            assert_eq!(s.branch, head);
            assert_eq!(s.changes(), "clean");
            assert_eq!((s.upstream, s.ahead, s.behind), (None, None, None));
        }
        let s = parse(b"# branch.head main\n# branch.upstream origin/main\n# branch.ab +0 -0\n")
            .unwrap();
        assert_eq!((s.ahead, s.behind), (Some(0), Some(0)));
    }

    #[test]
    fn counts_renames_deletions_and_unmerged_paths_once_per_category() {
        let s = parse(b"# branch.head topic\n2 R. N... rename\told\n1 .D N... removed\nu UU N... conflict\n? new\\nname\n").unwrap();
        assert_eq!(
            (s.staged, s.unstaged, s.conflicts, s.untracked),
            (1, 1, 1, 1)
        );
    }

    #[test]
    fn missing_or_malformed_status_is_not_clean() {
        assert!(parse(b"").is_err());
        assert!(parse(b"# branch.head main\n# branch.ab +? -?\n").is_err());
        assert!(parse(b"# branch.head main\n1 M\n").is_err());
    }
}
