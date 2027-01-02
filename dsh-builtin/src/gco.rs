use super::ShellProxy;
use dsh_types::{Context, ExitStatus};
use skim::prelude::*;
use skim::{SkimItemReceiver, SkimItemSender};
use std::process::Stdio;
use tracing::debug;

pub(crate) const USAGE: &str = "Usage: gco [--] [query]
Filter Git branches with an editable query. Enter checks out the selected
branch. Esc cancels. With no query a sole branch is checked out directly.";

pub fn description() -> &'static str {
    "Choose a Git branch to check out"
}

#[derive(Debug)]
struct BranchItem {
    label: String,
    reference: String,
    target: String,
}

impl SkimItem for BranchItem {
    fn text(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(&self.label)
    }

    fn output(&self) -> std::borrow::Cow<'_, str> {
        // Skim uses output for the preview command's {} placeholder.
        std::borrow::Cow::Borrowed(&self.reference)
    }
}

pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let query = match &argv[1..] {
        [arg] if matches!(arg.as_str(), "-h" | "--help") => {
            let _ = ctx.write_stdout(USAGE);
            return ExitStatus::ExitedWith(0);
        }
        [] => None,
        [arg] if arg == "--" => None,
        [arg] if !arg.starts_with('-') => Some(arg.as_str()),
        [sep, arg] if sep == "--" => Some(arg.as_str()),
        _ => {
            let _ = ctx.write_stderr(USAGE);
            return ExitStatus::ExitedWith(1);
        }
    };
    if !is_git_repository(proxy) {
        ctx.write_stderr("gco: not a git repository").ok();
        return ExitStatus::ExitedWith(1);
    }

    let branch_entries = match get_git_branches(proxy) {
        Ok(entries) => entries,
        Err(err) => {
            ctx.write_stderr(&format!("gco: failed to list branches: {err}"))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };

    debug!("get git branches {:?}", branch_entries);
    if branch_entries.is_empty() {
        ctx.write_stderr("gco: no branch found").ok();
        return ExitStatus::ExitedWith(1);
    }

    let branch = if query.is_none() && branch_entries.len() == 1 {
        branch_entries[0].target.clone()
    } else {
        if !ctx.interactive || !ctx.foreground {
            let _ = ctx.write_stderr("gco: selection requires an interactive foreground shell");
            return ExitStatus::ExitedWith(1);
        }
        match select_branch(branch_entries, query.unwrap_or_default()) {
            Ok(Some(target)) => target,
            Ok(None) => return ExitStatus::ExitedWith(0),
            Err(error) => {
                let _ = ctx.write_stderr(&format!("gco: {error}"));
                return ExitStatus::ExitedWith(1);
            }
        }
    };
    debug!("selected branch {:?}", branch);
    match checkout_branch(proxy, &["checkout", &branch]) {
        Ok(output) if output.status.success() => {
            ctx.write_stdout(String::from_utf8_lossy(&output.stdout).trim())
                .ok();
            ExitStatus::ExitedWith(0)
        }
        result => {
            let error = match result {
                Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_owned(),
                Err(err) => err.to_string(),
            };
            ctx.write_stderr(&format!("gco: failed to checkout branch: {error}"))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

fn branch_options(query: &str) -> anyhow::Result<SkimOptions> {
    SkimOptionsBuilder::default()
        .prompt("gco> ".to_owned())
        .query(query.to_owned())
        .select_1(false)
        .preview("git log --oneline --graph --color=always -n 20 {}".to_string())
        .build()
        .map_err(|error| anyhow::anyhow!("cannot configure branch picker: {error}"))
}

fn select_branch(branch_entries: Vec<BranchItem>, query: &str) -> anyhow::Result<Option<String>> {
    let options = branch_options(query)?;
    let (tx, rx): (SkimItemSender, SkimItemReceiver) = unbounded();
    for branch in branch_entries {
        tx.send(vec![Arc::new(branch)])
            .map_err(|_| anyhow::anyhow!("cannot load branches"))?;
    }
    drop(tx);
    let output = crate::skim_runner::run_skim_with(options, Some(rx))
        .ok_or_else(|| anyhow::anyhow!("branch picker unavailable"))?;
    if output.is_abort {
        return Ok(None);
    }
    Ok(output.selected_items.first().and_then(selected_target))
}

fn selected_target(item: &skim::item::MatchedItem) -> Option<String> {
    item.downcast_item::<BranchItem>()
        .map(|branch| branch.target.clone())
}

/// Check if current directory is within a git repository
fn is_git_repository(proxy: &mut dyn ShellProxy) -> bool {
    crate::runtime_spawn::runtime_command(proxy, "git")
        .and_then(|mut command| {
            command
                .args(["rev-parse", "--git-dir"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| anyhow::anyhow!("{e}"))
        })
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Run `git checkout` through the logical runtime: the same `git` the
/// shell would run, with exactly the exported child environment.
fn checkout_branch(
    proxy: &mut dyn ShellProxy,
    args: &[&str],
) -> std::io::Result<std::process::Output> {
    let mut command = crate::runtime_spawn::runtime_command(proxy, "git")
        .map_err(|e| std::io::Error::other(format!("{e}")))?;
    command.args(args).output()
}

/// Query refs directly: no color, worktree markers or detached-HEAD pseudo-branch.
fn get_git_branches(proxy: &mut dyn ShellProxy) -> Result<Vec<BranchItem>, String> {
    let args = [
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
        "refs/heads",
        "refs/remotes",
    ];
    let output = crate::runtime_spawn::runtime_command(proxy, "git")
        .map_err(|e| format!("failed to execute git: {e}"))?
        .args(args)
        .output()
        .map_err(|e| format!("failed to execute git: {e}"))?;

    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(error.trim().to_string());
    }

    // A ref that the text picker cannot represent must not hide unrelated
    // branches or supply a lossy replacement name to checkout.
    Ok(output
        .stdout
        .split(|&b| b == b'\n')
        .filter_map(|row| std::str::from_utf8(row).ok())
        .filter_map(branch_item)
        .collect())
}

fn branch_item(line: &str) -> Option<BranchItem> {
    let (reference, symbolic_target) = line.split_once('\0')?;
    if !symbolic_target.is_empty() {
        return None;
    }
    let (label, target) = if let Some(local) = reference.strip_prefix("refs/heads/") {
        (local, local)
    } else {
        // Retain the remote in the picker. As before, let Git check out
        // the local branch or infer its upstream from the short name.
        let remote = reference.strip_prefix("refs/remotes/")?;
        let (_, local) = remote.split_once('/')?;
        (reference.strip_prefix("refs/")?, local)
    };
    if target.is_empty() || target.starts_with('-') {
        return None;
    }
    Some(BranchItem {
        label: label.to_owned(),
        reference: reference.to_owned(),
        target: target.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkout_uses_a_ref_even_when_branch_display_is_decorated() {
        use crate::test_support::TestShellProxy;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join("git");
        std::fs::write(
            &git,
            r#"#!/bin/sh
case "$1" in
    rev-parse) echo .git ;;
    branch) printf '* \033[32mmain\033[0m\n' ;;
    for-each-ref) printf 'refs/heads/main\000\nrefs/heads/bad-\377\000\nrefs/remotes/origin/HEAD\000refs/remotes/origin/main\n' ;;
    checkout) printf '%s\n' "$@" > request ;;
    *) exit 1 ;;
esac
"#,
        ).unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut proxy = TestShellProxy {
            command_search_paths: vec![root.path().to_owned()],
            current_dir: root.path().to_owned(),
            ..Default::default()
        };
        let pid = nix::unistd::getpid();
        let ctx = Context::new_safe(pid, pid, false);
        assert_eq!(
            command(&ctx, vec!["gco".into()], &mut proxy),
            ExitStatus::ExitedWith(0)
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("request")).unwrap(),
            "checkout\nmain\n"
        );
    }

    #[test]
    fn picker_labels_do_not_change_checkout_targets() {
        for (line, label, target) in [
            ("refs/heads/main\0", "main", "main"),
            (
                "refs/heads/remotes/origin/team\0",
                "remotes/origin/team",
                "remotes/origin/team",
            ),
            (
                "refs/remotes/origin/feature/foo\0",
                "remotes/origin/feature/foo",
                "feature/foo",
            ),
            (
                "refs/remotes/upstream/v1.0\0",
                "remotes/upstream/v1.0",
                "v1.0",
            ),
        ] {
            let entry = branch_item(line).unwrap();
            assert_eq!(entry.text(), label);
            assert_eq!(entry.output(), line.trim_end_matches('\0'));
            let matched = skim::item::MatchedItem::new(
                Arc::new(entry),
                Default::default(),
                None,
                &Default::default(),
            );
            assert_eq!(selected_target(&matched).as_deref(), Some(target));
        }
        for line in [
            "refs/remotes/origin/HEAD\0refs/remotes/origin/main",
            "* (HEAD detached at deadbee)",
            "+ other",
            "refs/tags/main\0",
            "refs/remotes/origin/-bad\0",
        ] {
            assert!(branch_item(line).is_none(), "{line}");
        }
    }
}
