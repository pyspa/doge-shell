//! The worktree operations themselves: creating one for a branch, the skim
//! picker for removal, listing the linked worktrees git knows about, removal by
//! path, pruning, and handing the result to the user's editor.
use super::*;

/// Add a worktree for a branch
pub(super) fn add_worktree(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    branch: &str,
    create_new: bool,
) -> Result<PathBuf, String> {
    let worktree_path = get_worktree_path(proxy, branch)?;

    debug!(
        "Creating worktree at {:?} for branch {}",
        worktree_path, branch
    );

    // Check if path already exists
    if worktree_path.exists() {
        return Err(format!("path already exists: {}", worktree_path.display()));
    }

    let mut args = vec!["worktree", "add"];

    if create_new {
        args.push("-b");
        args.push(branch);
    }

    let path_str = worktree_path.to_string_lossy().to_string();
    args.push(&path_str);

    if !create_new {
        args.push(branch);
    }

    debug!("Executing: git {:?}", args);

    let output = crate::runtime_spawn::runtime_command(proxy, "git")
        .map_err(|e| format!("failed to execute git: {e}"))?
        .args(&args)
        .output()
        .map_err(|e| format!("failed to execute git: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(stderr.trim().to_string());
    }

    // Print git output if any
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !stdout.trim().is_empty() {
        ctx.write_stdout(stdout.trim()).ok();
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        ctx.write_stdout(stderr.trim()).ok();
    }

    Ok(worktree_path)
}

/// Remove worktree interactively using skim
pub(super) fn remove_worktree_interactive(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    force: bool,
) -> ExitStatus {
    // Get list of worktrees (excluding main)
    let worktrees = match get_linked_worktrees(proxy) {
        Ok(wt) => wt,
        Err(e) => {
            ctx.write_stderr(&format!("gwt: {}", e)).ok();
            return ExitStatus::ExitedWith(1);
        }
    };

    if worktrees.is_empty() {
        ctx.write_stderr("gwt: no linked worktrees found").ok();
        return ExitStatus::ExitedWith(0);
    }

    // With a single candidate there is no picker to accept or cancel.
    // Never consume a line of a piped script as confirmation.
    if worktrees.len() == 1 {
        let worktree = &worktrees[0];
        if !ctx.interactive || !ctx.foreground {
            let _ = ctx.write_stderr("gwt: removal requires interactive confirmation");
            return ExitStatus::ExitedWith(1);
        }
        let action = if force { "Force remove" } else { "Remove" };
        let prompt = format!("{action} worktree {worktree}? This will delete the directory.");
        return match proxy.confirm_action(&prompt) {
            Ok(true) => remove_worktree(ctx, proxy, worktree, force),
            Ok(false) => ExitStatus::ExitedWith(130),
            Err(err) => {
                let _ = ctx.write_stderr(&format!("gwt: confirmation failed: {err}"));
                ExitStatus::ExitedWith(1)
            }
        };
    }

    // Multiple worktrees - use skim for selection
    let options = SkimOptionsBuilder::default()
        .prompt("Select worktree to remove> ".to_string())
        .bind(vec!["Enter:accept".to_string()])
        .build()
        .map_err(|e| format!("failed to build skim options: {}", e));

    let options = match options {
        Ok(o) => o,
        Err(e) => {
            let _ = ctx.write_stderr(&format!("gwt: {}", e));
            return ExitStatus::ExitedWith(1);
        }
    };

    let (tx_item, rx_item): (SkimItemSender, SkimItemReceiver) = unbounded();
    for wt in worktrees {
        let _ = tx_item.send(vec![Arc::new(StringItem(wt))]);
    }
    drop(tx_item);

    let selected = crate::skim_runner::run_skim_with(options, Some(rx_item))
        .map(|out| {
            if out.is_abort {
                Vec::new()
            } else {
                out.selected_items
            }
        })
        .unwrap_or_default();

    if selected.is_empty() {
        return ExitStatus::ExitedWith(0);
    }

    let worktree_path = selected[0].output().to_string();
    remove_worktree(ctx, proxy, &worktree_path, force)
}

/// Get list of linked worktrees (excluding main worktree)
pub(super) fn get_linked_worktrees(proxy: &mut dyn ShellProxy) -> Result<Vec<String>, String> {
    let output = crate::runtime_spawn::runtime_command(proxy, "git")
        .map_err(|e| format!("failed to execute git: {e}"))?
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()
        .map_err(|e| format!("failed to execute git: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(stderr.trim().to_string());
    }

    // Git lists the main repository first even when it is bare. Skip
    // that record exactly once and keep each linked path unquoted.
    output
        .stdout
        .split(|&byte| byte == 0)
        .filter_map(|field| field.strip_prefix(b"worktree "))
        .skip(1)
        .map(|path| {
            std::str::from_utf8(path)
                .map(str::to_owned)
                .map_err(|_| "linked worktree path is not valid UTF-8".to_string())
        })
        .collect()
}

/// Remove a single worktree
fn remove_worktree(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    path: &str,
    force: bool,
) -> ExitStatus {
    debug!("Removing worktree: {} (force: {})", path, force);

    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(path);

    let output = crate::runtime_spawn::runtime_command(proxy, "git").and_then(|mut command| {
        command
            .args(args)
            .output()
            .map_err(|e| anyhow::anyhow!("failed to execute git: {e}"))
    });

    match output {
        Ok(output) => {
            if output.status.success() {
                ctx.write_stdout(&format!("Removed worktree: {}", path))
                    .ok();
                ExitStatus::ExitedWith(0)
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                // Try force remove if normal remove fails
                ctx.write_stderr(&format!(
                    "gwt: failed to remove (try with force): {}",
                    stderr.trim()
                ))
                .ok();
                ExitStatus::ExitedWith(1)
            }
        }
        Err(e) => {
            ctx.write_stderr(&format!("gwt: failed to execute git: {}", e))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Prune stale worktrees
pub(super) fn prune_worktrees(ctx: &Context, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let output = crate::runtime_spawn::runtime_command(proxy, "git").and_then(|mut command| {
        command
            .args(["worktree", "prune", "-v"])
            .output()
            .map_err(|e| anyhow::anyhow!("failed to execute git: {e}"))
    });

    match output {
        Ok(output) => {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if stdout.trim().is_empty() {
                    ctx.write_stdout("No stale worktrees to prune").ok();
                } else {
                    ctx.write_stdout(stdout.trim()).ok();
                }
                ExitStatus::ExitedWith(0)
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                ctx.write_stderr(&format!("gwt: {}", stderr.trim())).ok();
                ExitStatus::ExitedWith(1)
            }
        }
        Err(e) => {
            ctx.write_stderr(&format!("gwt: failed to execute git: {}", e))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Open editor at the given path
pub(super) fn open_editor(ctx: &Context, proxy: &mut dyn ShellProxy, path: &Path) -> ExitStatus {
    // Logical shell variables (exported or not): never the process
    // environment. Keeps the file's historical EDITOR-first order; a blank
    // value counts as unset and falls through, like every other editor path.
    let configured = proxy
        .get_var("EDITOR")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            proxy
                .get_var("VISUAL")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        });
    let editor = configured.unwrap_or_else(|| "vi".to_string());

    debug!("Opening editor {} at {:?}", editor, path);

    // Split editor command in case it has arguments (e.g., "code -n")
    let parts: Vec<&str> = editor.split_whitespace().collect();
    if parts.is_empty() {
        ctx.write_stderr("gwt: no editor configured").ok();
        return ExitStatus::ExitedWith(1);
    }

    let command = match crate::runtime_spawn::runtime_command(proxy, parts[0]) {
        Ok(command) => command,
        Err(e) => {
            ctx.write_stderr(&format!("gwt: failed to open editor {}: {}", parts[0], e))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };
    let mut cmd = command;
    for arg in &parts[1..] {
        cmd.arg(arg);
    }
    cmd.arg(path);

    match cmd.spawn() {
        Ok(_) => {
            ctx.write_stdout(&format!("Opened {} in {}", path.display(), parts[0]))
                .ok();
            ExitStatus::ExitedWith(0)
        }
        Err(e) => {
            ctx.write_stderr(&format!("gwt: failed to open editor {}: {}", parts[0], e))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestShellProxy;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_the_first_worktree_is_skipped_for_normal_and_bare_repositories() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join("git");
        let mut proxy = TestShellProxy {
            command_search_paths: vec![root.path().to_owned()],
            current_dir: root.path().to_owned(),
            ..Default::default()
        };
        for main in ["HEAD abc\nbranch refs/heads/main", "bare"] {
            let mut listing = format!("worktree /main\n{main}\n\n");
            let mut expected = Vec::new();
            for next in [None, Some("/one tree"), Some("/two")] {
                if let Some(path) = next {
                    listing.push_str(&format!("worktree {path}\nHEAD abc\ndetached\n\n"));
                    expected.push(path);
                }
                let script = format!(
                    "#!/bin/sh\n[ \"$4\" = -z ] || exit 1\nprintf '{}'\n",
                    listing
                        .replace('\n', "\\000")
                        .replace("detached", "branch refs/heads/topic-\\377")
                );
                std::fs::write(&git, script).unwrap();
                std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
                assert_eq!(
                    get_linked_worktrees(&mut proxy).unwrap(),
                    expected,
                    "{main}"
                );
            }
        }
        std::fs::write(
            &git,
            "#!/bin/sh\nprintf 'worktree /main\\000\\000worktree /bad-\\377\\000\\000'\n",
        )
        .unwrap();
        assert!(
            get_linked_worktrees(&mut proxy)
                .unwrap_err()
                .contains("UTF-8")
        );
    }

    #[test]
    fn single_worktree_requires_explicit_confirmation_even_with_force() {
        let root = tempfile::tempdir().unwrap();
        let git = root.path().join("git");
        std::fs::write(
            &git,
            r#"#!/bin/sh
case "$1 $2" in
    "worktree list") printf 'worktree /main\000\000worktree /one tree\000\000' ;;
    "worktree remove") printf '%s\n' "$@" > requests ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let request = root.path().join("requests");
        let pid = nix::unistd::getpid();
        let mut ctx = Context::new_safe(pid, pid, true);
        let mut proxy = TestShellProxy {
            command_search_paths: vec![root.path().to_owned()],
            current_dir: root.path().to_owned(),
            ..Default::default()
        };
        ctx.interactive = true;
        for force in [false, true] {
            assert_eq!(
                remove_worktree_interactive(&ctx, &mut proxy, force),
                ExitStatus::ExitedWith(130)
            );
            assert!(!request.exists());
        }
        assert_eq!(proxy.confirm_calls, 2);
        proxy.confirm_result = true;
        ctx.interactive = false;
        assert_eq!(
            remove_worktree_interactive(&ctx, &mut proxy, true),
            ExitStatus::ExitedWith(1)
        );
        assert!(!request.exists());
        assert_eq!(proxy.confirm_calls, 2);
        ctx.interactive = true;
        assert_eq!(
            remove_worktree_interactive(&ctx, &mut proxy, true),
            ExitStatus::ExitedWith(0)
        );
        assert_eq!(proxy.confirm_calls, 3);
        assert_eq!(
            std::fs::read_to_string(request).unwrap(),
            "worktree\nremove\n--force\n/one tree\n"
        );
    }
}
