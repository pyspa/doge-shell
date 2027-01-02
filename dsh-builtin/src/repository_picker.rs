//! Local repository discovery and selection. The caller decides what to do with the path.

use crate::ShellProxy;
use anyhow::{Context as _, Result, ensure};

pub(crate) fn list(proxy: &mut dyn ShellProxy) -> Result<Vec<String>> {
    let output = crate::runtime_spawn::runtime_command(proxy, "rrc")?
        .arg("list")
        .output()
        .context("failed to run rrc list")?;
    ensure!(
        output.status.success(),
        "rrc list failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );

    // Keep whitespace and shell metacharacters literal. Lossy conversion could
    // silently select a different directory.
    let stdout = std::str::from_utf8(&output.stdout).context("non-UTF-8 path in rrc list")?;
    stdout
        .split('\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            ensure!(
                !line.chars().any(char::is_control),
                "control character in rrc path"
            );
            Ok(line.to_owned())
        })
        .collect()
}

/// Offer all paths even when the initial query has a single match. Editing
/// the query can reveal another repository. None means no selection.
pub(crate) fn pick(
    ctx: &dsh_types::Context,
    proxy: &mut dyn ShellProxy,
    args: &[String],
    prompt: &str,
    usage: &str,
) -> Result<Option<String>> {
    let query = match args.first().map(String::as_str) {
        Some("-h" | "--help") => {
            ctx.write_stdout(usage)?;
            return Ok(None);
        }
        Some("--list") => {
            ensure!(args.len() == 1, "{usage}");
            for path in list(proxy)? {
                ctx.write_stdout(&path)?;
            }
            return Ok(None);
        }
        Some("--") => args.get(1).map_or("", String::as_str),
        Some(flag) if flag.starts_with('-') => anyhow::bail!("{usage}"),
        // Like the fish function, use only the first argument as the query.
        query => query.unwrap_or_default(),
    };

    ensure!(
        ctx.interactive && ctx.foreground,
        "requires an interactive foreground shell; use --list to print paths"
    );
    let paths = list(proxy)?;
    ensure!(!paths.is_empty(), "rrc list returned no repositories");

    crate::skim_runner::pick_path(paths, prompt, query)
}

/// Use the listed root, even if the current shell has Git overrides.
pub(crate) fn git_at(
    runtime: &dsh_types::process_runtime::CommandRuntimeSnapshot,
    path: &str,
) -> Result<std::process::Command> {
    // Do not accidentally report an ancestor repository for a stale entry.
    ensure!(
        runtime.current_dir().join(path).join(".git").exists(),
        "missing .git"
    );
    let mut git = runtime
        .std_command("git")
        .context("command not found: git")?;
    git.env_remove("GIT_DIR")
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
        ]);
    Ok(git)
}

pub(crate) fn unique_paths(proxy: &mut dyn ShellProxy) -> Result<Vec<String>> {
    let mut paths = list(proxy)?;
    paths.sort_unstable();
    paths.dedup();
    Ok(paths)
}
