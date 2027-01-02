//! Pick a file with skim and change to its containing directory.

use crate::ShellProxy;
use anyhow::{Context as _, Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use skim::SkimItem;
use std::borrow::Cow;
use std::path::Path;

pub(crate) const USAGE: &str = "Usage: cdf [--] [query]
       cdf -h | --help
Search files under the current directory with fd. Enter changes to the
selected file's parent directory. Esc cancels. Alt+o opens the same picker.";

pub(crate) fn description() -> &'static str {
    "Choose a file and change to its parent directory"
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match run(ctx, &argv[1..], proxy) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("cdf: {err:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn run(ctx: &Context, args: &[String], proxy: &mut dyn ShellProxy) -> Result<()> {
    let query = match args.first().map(String::as_str) {
        Some("-h" | "--help") => return ctx.write_stdout(USAGE),
        Some("--") => args.get(1).map_or("", String::as_str),
        first => first.unwrap_or_default(),
    };
    ensure!(
        ctx.interactive && ctx.foreground,
        "requires an interactive foreground shell"
    );
    if let Some(parent) = pick_parent(&proxy.command_runtime_snapshot()?, query)? {
        proxy
            .changepwd(&parent)
            .context("cannot change directory")?;
    }
    Ok(())
}

pub(crate) struct FileItem(pub(crate) String);

impl SkimItem for FileItem {
    fn text(&self) -> Cow<'_, str> {
        if self.0.chars().any(char::is_control) {
            Cow::Owned(self.0.escape_debug().to_string())
        } else {
            Cow::Borrowed(&self.0)
        }
    }

    fn output(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.0)
    }
}

/// Shared by the cdf builtin and Alt+o. Only the caller owns the live shell.
pub fn pick_parent(runtime: &CommandRuntimeSnapshot, query: &str) -> Result<Option<String>> {
    Ok(pick_file(runtime, "cdf> ", query)?.map(|file| {
        Path::new(&file)
            .parent()
            .and_then(Path::to_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(".")
            .to_owned()
    }))
}

pub(crate) fn pick_file(
    runtime: &CommandRuntimeSnapshot,
    prompt: &str,
    query: &str,
) -> Result<Option<String>> {
    // NUL records preserve spaces and newlines. Skim handles match highlighting.
    let output = runtime
        .std_command("fd")
        .or_else(|| runtime.std_command("fdfind"))
        .context("command not found: fd (or fdfind)")?
        .args(["--type", "file", "--color=never", "--print0"])
        .output()
        .context("failed to run fd")?;
    ensure!(
        output.status.success(),
        "fd failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let mut files = output
        .stdout
        .split(|b| *b == 0)
        .filter(|path| !path.is_empty())
        .filter_map(|path| std::str::from_utf8(path).ok())
        // fd adds "./" in NUL mode. Keep it out of skim's search text.
        .map(|path| FileItem(path.strip_prefix("./").unwrap_or(path).to_owned()))
        .peekable();
    if files.peek().is_none() {
        return Ok(None);
    }
    crate::skim_runner::pick_path(files, prompt, query)
}
