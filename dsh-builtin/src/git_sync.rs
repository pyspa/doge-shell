//! Pick a remote-tracking branch and confirm the direction before contacting Git.
use crate::{ShellProxy, interactive_input, runtime_spawn::duplicate_fd, skim_runner};
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use std::borrow::Cow;

pub(crate) const PUSH_USAGE: &str = "Usage: gpush [--] [query]
Choose a remote branch and confirm pushing HEAD to it. No force push.";
pub(crate) const PULL_USAGE: &str = "Usage: gpull [--ff-only] [--] [query]
Choose a remote branch and confirm a fast-forward-only pull.";

pub(crate) fn push(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    command(ctx, &argv[1..], proxy, Action::Push)
}
pub(crate) fn pull(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    command(ctx, &argv[1..], proxy, Action::Pull)
}

#[derive(Clone, Copy)]
enum Action {
    Push,
    Pull,
}

fn command(
    ctx: &Context,
    args: &[String],
    proxy: &mut dyn ShellProxy,
    action: Action,
) -> ExitStatus {
    match run(ctx, args, proxy, action) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(e) => {
            let name = match action {
                Action::Push => "gpush",
                Action::Pull => "gpull",
            };
            let _ = ctx.write_stderr(&format!("{name}: {e:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn git(runtime: &CommandRuntimeSnapshot, args: &[&str]) -> Result<String> {
    let out = runtime
        .std_command("git")
        .context("command not found: git")?
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8(out.stdout)?)
}

struct Branch(String);
impl skim::SkimItem for Branch {
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.0)
    }
}

fn split_branch<'a>(name: &'a str, remotes: &str) -> Option<(&'a str, &'a str)> {
    // A remote name can itself contain slashes. Never guess between two
    // configured remotes that could own the same tracking ref.
    let mut matches = remotes.lines().filter_map(|r| {
        let branch = name.strip_prefix(r)?.strip_prefix('/')?;
        Some((&name[..r.len()], branch))
    });
    let pair = matches.next()?;
    matches.next().is_none().then_some(pair)
}

fn branches<'a>(refs: &'a str, remotes: &'a str) -> impl Iterator<Item = Branch> + 'a {
    refs.lines().filter_map(|line| {
        let name = line.strip_suffix('\0')?.strip_prefix("refs/remotes/")?;
        split_branch(name, remotes)?;
        Some(Branch(name.to_owned()))
    })
}

fn run(
    ctx: &Context,
    mut args: &[String],
    proxy: &mut dyn ShellProxy,
    action: Action,
) -> Result<()> {
    let (usage, prompt) = match action {
        Action::Push => (PUSH_USAGE, "gpush> "),
        Action::Pull => (PULL_USAGE, "gpull> "),
    };
    if matches!(action, Action::Pull) && args.first().is_some_and(|a| a == "--ff-only") {
        args = &args[1..];
    }
    let query = match args {
        [arg] if matches!(arg.as_str(), "-h" | "--help") => return ctx.write_stdout(usage),
        [] => "",
        [arg] if !arg.starts_with('-') => arg,
        [sep, arg] if sep == "--" => arg,
        _ => anyhow::bail!(usage),
    };
    ensure!(
        ctx.interactive && ctx.foreground,
        "requires an interactive foreground shell"
    );
    let runtime = proxy.command_runtime_snapshot()?;
    let head = || {
        git(&runtime, &["symbolic-ref", "--quiet", "HEAD"])
            .context("a checked-out branch is required")
    };
    let current = head()?;
    let local = current
        .trim_end()
        .strip_prefix("refs/heads/")
        .context("invalid local branch")?;
    let remotes = git(&runtime, &["remote"])?;
    let refs = git(
        &runtime,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(symref)",
            "refs/remotes/",
        ],
    )?;
    let mut items = branches(&refs, &remotes).peekable();
    ensure!(
        items.peek().is_some(),
        "no unambiguous remote branches found"
    );
    let Some(selected) = skim_runner::pick_path(items, prompt, query)? else {
        return Ok(());
    };
    let (remote, branch) = split_branch(&selected, &remotes).context("unknown remote")?;
    let mut cmd = runtime
        .std_command("git")
        .context("command not found: git")?;
    let question = match action {
        Action::Push => {
            cmd.args([
                "push",
                "--no-follow-tags",
                "--",
                remote,
                &format!("HEAD:refs/heads/{branch}"),
            ]);
            format!("Push {local} (HEAD) -> {selected}?")
        }
        Action::Pull => {
            cmd.args([
                "pull",
                "--ff-only",
                "--no-rebase",
                "--",
                remote,
                &format!("refs/heads/{branch}"),
            ]);
            format!("Pull {selected} -> {local} (ff-only)?")
        }
    };
    if !interactive_input::confirm_on_terminal(&question)? {
        return Ok(());
    }
    ensure!(head()? == current, "current branch changed, retry");
    let status = cmd
        .stdout(duplicate_fd(ctx.outfile)?)
        .stderr(duplicate_fd(ctx.errfile)?)
        .status()?;
    ensure!(status.success(), "git failed ({status})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn excludes_symbolic_stale_and_ambiguous_refs() {
        let refs = "refs/remotes/origin/HEAD\0refs/remotes/origin/main\nrefs/remotes/gone/main\0\nrefs/remotes/team/a/main\0\nrefs/remotes/team/b/c\0\n";
        let found: Vec<_> = branches(refs, "origin\nteam\nteam/a\n")
            .map(|b| b.0)
            .collect();
        assert_eq!(found, ["team/b/c"]);
    }
}
