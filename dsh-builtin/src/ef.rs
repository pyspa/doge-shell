//! Select an editor target. The parent shell owns the editor and recent files.

use crate::{CoreShellAction, ShellProxy, cdf, ga, skim_runner};
use anyhow::{Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use std::path::PathBuf;

pub use crate::ed::open_frame;

pub(crate) const USAGE: &str =
    "Usage: ef [--terminal | --emacs] [--changed | --recent] [--] [path-or-query]
       ef [--terminal | --emacs] --new [--] path
Open an existing file directly or search with fd. --new passes a path to the
editor without searching. --changed lists Git changes, --recent lists files
opened with ef in this session. Use VISUAL then EDITOR, --terminal to skip
VISUAL, or --emacs for a new graphical Emacs frame.";

pub(crate) fn description() -> &'static str {
    "Find and edit a file"
}

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match proxy.dispatch_core_action(ctx, CoreShellAction::EditFile, argv) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(error) => {
            let _ = ctx.write_stderr(&format!("ef: {error:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Editor {
    Default,
    Terminal,
    Emacs,
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Files,
    New,
    Changed,
    Recent,
}

pub fn select_file(
    ctx: &Context,
    args: &[String],
    runtime: &CommandRuntimeSnapshot,
    recent: &[PathBuf],
) -> Result<Option<(Editor, PathBuf)>> {
    let mut editor = Editor::Default;
    let mut source = Source::Files;
    let mut operand = None;
    let mut positional = false;
    for arg in args {
        if !positional && arg.starts_with('-') {
            match arg.as_str() {
                "-h" | "--help" => {
                    ctx.write_stdout(USAGE)?;
                    return Ok(None);
                }
                "--" => positional = true,
                "--terminal" if editor == Editor::Default => editor = Editor::Terminal,
                "--emacs" if editor == Editor::Default => editor = Editor::Emacs,
                "--new" if source == Source::Files => source = Source::New,
                "--changed" if source == Source::Files => source = Source::Changed,
                "--recent" if source == Source::Files => source = Source::Recent,
                _ => anyhow::bail!(USAGE),
            }
        } else {
            ensure!(operand.replace(arg.as_str()).is_none(), USAGE);
        }
    }

    let cwd = runtime.current_dir();
    let query = operand.unwrap_or_default();
    if source == Source::New {
        ensure!(!query.is_empty(), USAGE);
        let target = cwd.join(query);
        ensure!(!target.exists() || target.is_file(), "not a regular file");
        return Ok(Some((editor, target)));
    }
    if source == Source::Files && !query.is_empty() {
        let path = cwd.join(query);
        if path.try_exists()? {
            ensure!(path.is_file(), "not a regular file");
            return Ok(Some((editor, path)));
        }
    }
    ensure!(
        ctx.interactive && ctx.foreground,
        "selection requires an interactive foreground shell"
    );
    let path = match source {
        Source::Files => cdf::pick_file(runtime, "ef> ", query)?.map(|name| cwd.join(name)),
        Source::Changed => {
            let (root, paths) = ga::status_paths(runtime, true).map_err(anyhow::Error::msg)?;
            let files = paths
                .into_iter()
                .map(|(_, path)| path)
                .filter(|p| root.join(p).is_file());
            choose(files, query)?.map(|path| root.join(path))
        }
        Source::Recent => choose(recent.iter().filter(|p| p.is_file()).cloned(), query)?,
        Source::New => unreachable!(),
    };
    Ok(path.map(|path| (editor, path)))
}

fn choose(files: impl Iterator<Item = PathBuf>, query: &str) -> Result<Option<PathBuf>> {
    let mut items = files
        .filter_map(|p| p.into_os_string().into_string().ok())
        .map(cdf::FileItem)
        .peekable();
    if items.peek().is_none() {
        return Ok(None);
    }
    Ok(skim_runner::pick_path(items, "ef> ", query)?.map(PathBuf::from))
}
