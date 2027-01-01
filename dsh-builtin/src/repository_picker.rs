//! Local repository discovery and selection. The caller decides what to do with the path.

use crate::ShellProxy;
use anyhow::{Context as _, Result, ensure};
use skim::prelude::*;

fn list(proxy: &mut dyn ShellProxy) -> Result<Vec<String>> {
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

    let options = SkimOptionsBuilder::default()
        .prompt(prompt.to_owned())
        .query(query.to_owned())
        .inline_info(true)
        .select_1(false)
        .build()
        .map_err(|err| anyhow::anyhow!("cannot configure repository picker: {err}"))?;
    let (tx, rx): (SkimItemSender, SkimItemReceiver) = unbounded();
    for path in paths {
        tx.send(vec![Arc::new(path)])
            .context("cannot load repository picker")?;
    }
    drop(tx);

    let result = crate::skim_runner::run_skim_with(options, Some(rx))
        .context("repository picker unavailable")?;
    if result.is_abort {
        return Ok(None);
    }
    Ok(result
        .selected_items
        .first()
        .map(|item| item.output().into_owned()))
}
