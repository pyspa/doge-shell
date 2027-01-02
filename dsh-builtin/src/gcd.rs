//! Change to a local repository selected from rrc.

use crate::{ShellProxy, repository_picker};
use anyhow::{Context as _, Result};
use dsh_types::{Context, ExitStatus};

pub(crate) const USAGE: &str = "Usage: gcd [--dirty | --ahead | --behind | --diverged] [--] [query]
       gcd --list [--dirty | --ahead | --behind | --diverged]
       gcd -h | --help
Select a directory from rrc list. Enter changes directory, Esc cancels.
Use --dirty to limit results to worktrees with local changes.
Upstream filters compare local tracking refs without fetching. --diverged
requires commits on both sides. Use --list to print the paths without opening the picker.";

pub(crate) fn description() -> &'static str {
    "Choose a local repository from rrc list and change directory"
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("gcd: {err:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    let selection = match args {
        [flag, rest @ ..] if is_filter(flag) => filtered(ctx, proxy, flag, rest)?,
        [list, flag] if list == "--list" && is_filter(flag) => {
            filtered(ctx, proxy, flag, &args[..1])?
        }
        _ => repository_picker::pick(ctx, proxy, args, "gcd> ", USAGE)?,
    };
    if let Some(path) = selection {
        proxy
            .changepwd(&path)
            .with_context(|| format!("changing directory to {path}"))?;
    }
    Ok(())
}

struct RepoItem {
    path: String,
    label: String,
}

impl skim::SkimItem for RepoItem {
    fn text(&self) -> std::borrow::Cow<'_, str> {
        self.label.as_str().into()
    }

    fn output(&self) -> std::borrow::Cow<'_, str> {
        self.path.as_str().into()
    }
}

fn is_filter(flag: &str) -> bool {
    matches!(flag, "--dirty" | "--ahead" | "--behind" | "--diverged")
}

fn filtered(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    flag: &str,
    args: &[String],
) -> Result<Option<String>> {
    let query = match args {
        [] => Some(""),
        [arg] if arg == "--list" => None,
        [arg] if !arg.starts_with('-') => Some(arg.as_str()),
        [sep, arg] if sep == "--" => Some(arg.as_str()),
        _ => anyhow::bail!(USAGE),
    };
    anyhow::ensure!(
        query.is_none() || (ctx.interactive && ctx.foreground),
        "requires an interactive foreground shell; use --list to print paths"
    );
    let runtime = proxy.command_runtime_snapshot()?;
    let mut items = Vec::new();
    let mut errors = 0;
    for path in repository_picker::unique_paths(proxy)? {
        match crate::gstatus::inspect(&runtime, &path) {
            Ok(s) => {
                let detail = if flag == "--dirty" && s.dirty() {
                    s.changes()
                } else {
                    let (Some(a), Some(b)) = (s.ahead, s.behind) else {
                        continue;
                    };
                    let matches = match flag {
                        "--ahead" => a > 0,
                        "--behind" => b > 0,
                        "--diverged" => a > 0 && b > 0,
                        _ => false,
                    };
                    if !matches {
                        continue;
                    }
                    format!("↑{a} ↓{b}")
                };
                items.push(RepoItem {
                    label: format!("{path}  [{}]  {detail}", s.branch),
                    path,
                });
            }
            Err(err) => {
                errors += 1;
                ctx.write_stderr(&format!("gcd: {path}: {err:#}"))?;
            }
        }
    }
    let Some(query) = query else {
        for item in items {
            ctx.write_stdout(&item.path)?;
        }
        anyhow::ensure!(errors == 0, "failed to inspect {errors} repositories");
        return Ok(None);
    };
    if items.is_empty() {
        anyhow::ensure!(errors == 0, "failed to inspect {errors} repositories");
        ctx.write_stdout(if flag == "--dirty" {
            "No repositories with local changes."
        } else {
            "No matching repositories."
        })?;
        return Ok(None);
    }
    crate::skim_runner::pick_path(items, "gcd> ", query)
}
