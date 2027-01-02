//! Count changes authored today in the current checkout or each rrc repository.

use crate::{ShellProxy, repository_picker};
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use serde::Serialize;
use tabled::{builder::Builder, settings::Style};

pub(crate) const USAGE: &str = "Usage: gtoday [--all] [--json]
Count commits since local midnight reachable from HEAD whose author email
matches the repository's user.email. --all visits each path in rrc list.
Binary files contribute no line counts. No fetch is performed.";

pub(crate) fn description() -> &'static str {
    "Summarize today's Git commits, additions and deletions"
}

#[derive(Default, Serialize)]
struct Counts {
    commits: u64,
    added: u64,
    deleted: u64,
}

#[derive(Serialize)]
struct Row {
    path: String,
    #[serde(flatten)]
    counts: Option<Counts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(e) => {
            let _ = ctx.write_stderr(&format!("gtoday: {e:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    let (mut all, mut json) = (false, false);
    for arg in args {
        match arg.as_str() {
            "--all" if !all => all = true,
            "--json" if !json => json = true,
            "--help" | "-h" => return ctx.write_stdout(USAGE),
            _ => anyhow::bail!(USAGE),
        }
    }
    let runtime = proxy.command_runtime_snapshot()?;
    let paths = if all {
        repository_picker::unique_paths(proxy)?
    } else {
        vec![
            runtime
                .current_dir()
                .to_str()
                .context("non-UTF-8 working directory")?
                .to_owned(),
        ]
    };
    let mut total = Counts::default();
    let mut rows = Vec::new();
    let mut errors = 0;
    for path in paths {
        match inspect(&runtime, all.then_some(path.as_str())) {
            Ok(counts) => {
                total.commits += counts.commits;
                total.added += counts.added;
                total.deleted += counts.deleted;
                rows.push(Row {
                    path,
                    counts: Some(counts),
                    error: None,
                });
            }
            Err(e) => {
                errors += 1;
                rows.push(Row {
                    path,
                    counts: None,
                    error: Some(format!("{e:#}")),
                });
            }
        }
    }
    if json {
        ctx.write_stdout(&serde_json::json!({"repositories":rows,"total":total}).to_string())?;
    } else {
        let mut table = Builder::default();
        table.push_record(["REPOSITORY", "COMMITS", "ADDED", "DELETED"]);
        for row in &rows {
            if let Some(c) = &row.counts {
                table.push_record(c.cells(row.path.clone()));
            } else if let Some(error) = &row.error {
                ctx.write_stderr(&format!("gtoday: {}: {error}", row.path))?;
            }
        }
        if all {
            table.push_record(total.cells("Total".into()));
        }
        ctx.write_stdout(&table.build().with(Style::blank()).to_string())?;
    }
    ensure!(errors == 0, "failed to inspect {errors} repositories");
    Ok(())
}

impl Counts {
    fn cells(&self, path: String) -> [String; 4] {
        [
            path,
            self.commits.to_string(),
            format!("+{}", self.added),
            format!("-{}", self.deleted),
        ]
    }
}

fn inspect(runtime: &CommandRuntimeSnapshot, path: Option<&str>) -> Result<Counts> {
    let git = || match path {
        Some(root) => repository_picker::git_at(runtime, root),
        None => {
            let mut git = runtime
                .std_command("git")
                .context("command not found: git")?;
            git.env("GIT_NO_LAZY_FETCH", "1");
            Ok(git)
        }
    };
    let config = git()?.args(["config", "--get", "user.email"]).output()?;
    let email = config.stdout.trim_ascii();
    ensure!(
        config.status.success() && !email.is_empty(),
        "set Git user.email to identify your commits"
    );
    let log = git()?
        .args([
            "log",
            "--since-as-filter=midnight",
            "--root",
            "--until=now",
            "--format=@%ae",
            "--no-color",
            "--no-notes",
            "--no-show-signature",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "HEAD",
            "--",
        ])
        .output()?;
    if !log.status.success() {
        // A new repository can have a symbolic HEAD but no initial commit yet.
        let head = git()?.args(["symbolic-ref", "-q", "HEAD"]).output()?;
        if head.status.success() {
            let name = std::str::from_utf8(&head.stdout)?.trim();
            if git()?
                .args(["show-ref", "--verify", "--quiet", name])
                .output()?
                .status
                .code()
                == Some(1)
            {
                return Ok(Counts::default());
            }
        }
        anyhow::bail!(
            "git log failed: {}",
            String::from_utf8_lossy(&log.stderr).trim()
        );
    }
    count_log(&log.stdout, email)
}

// Git quotes embedded tabs and newlines in numstat filenames without -z.
// Read only the first two columns, keeping arbitrary filename bytes opaque.
fn count_log(bytes: &[u8], email: &[u8]) -> Result<Counts> {
    let mut counts = Counts::default();
    let mut mine = false;
    for line in bytes.split(|&b| b == b'\n') {
        if let Some(author) = line.strip_prefix(b"@") {
            mine = author.eq_ignore_ascii_case(email);
            counts.commits += u64::from(mine);
        } else if mine && !line.is_empty() {
            let mut fields = line.splitn(3, |&b| b == b'\t');
            let added = fields.next().unwrap();
            let deleted = fields.next().context("invalid git numstat")?;
            ensure!(fields.next().is_some(), "invalid git numstat");
            if added != b"-" || deleted != b"-" {
                counts.added += std::str::from_utf8(added)?.parse::<u64>()?;
                counts.deleted += std::str::from_utf8(deleted)?.parse::<u64>()?;
            }
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_exact_author_and_ignores_binary_and_filename_bytes() {
        let c = count_log(
            b"@a@b.com\n\n3\t2\t\xff\n-\t-\timage\n@ba@b.com\n9\t9\tother\n@A@B.COM\n",
            b"a@b.com",
        )
        .unwrap();
        assert_eq!((c.commits, c.added, c.deleted), (2, 3, 2));
    }
}
