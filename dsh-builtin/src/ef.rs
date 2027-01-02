//! Select an editor target. The parent shell owns the editor and recent files.

use crate::{CoreShellAction, ShellProxy, cdf, ga, skim_runner};
use anyhow::{Result, ensure};
use dsh_types::{Context, ExitStatus, process_runtime::CommandRuntimeSnapshot};
use std::path::PathBuf;

mod grep;
pub use crate::ed::open_frame;

pub(crate) const USAGE: &str =
    "Usage: ef [--terminal | --emacs] [--changed | --recent] [--] [path-or-query]
       ef [--terminal | --emacs] --grep pattern [--changed]
       ef [--terminal | --emacs] --new [--] path
--grep uses rg to select a matching line and open it in the editor.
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

pub struct Target {
    pub editor: Editor,
    pub path: PathBuf,
    pub line: Option<u32>,
}

pub fn select_file(
    ctx: &Context,
    args: &[String],
    runtime: &CommandRuntimeSnapshot,
    recent: &[PathBuf],
) -> Result<Option<Target>> {
    let mut editor = Editor::Default;
    let mut source = Source::Files;
    let mut operand = None;
    let mut grep = None;
    let mut positional = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if !positional && arg.starts_with('-') {
            match arg.as_str() {
                "-h" | "--help" => {
                    ctx.write_stdout(USAGE)?;
                    return Ok(None);
                }
                "--grep" if grep.is_none() => {
                    grep = Some(args.next().ok_or_else(|| anyhow::anyhow!(USAGE))?)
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
    let file = |path| Target {
        editor,
        path,
        line: None,
    };
    if let Some(pattern) = grep {
        ensure!(
            !pattern.is_empty()
                && operand.is_none()
                && matches!(source, Source::Files | Source::Changed),
            USAGE
        );
        ensure!(
            ctx.interactive && ctx.foreground,
            "selection requires an interactive foreground shell"
        );
        return grep::select(runtime, pattern, source == Source::Changed, editor);
    }
    let query = operand.unwrap_or_default();
    if source == Source::New {
        ensure!(!query.is_empty(), USAGE);
        let target = cwd.join(query);
        ensure!(!target.exists() || target.is_file(), "not a regular file");
        return Ok(Some(file(target)));
    }
    if source == Source::Files && !query.is_empty() {
        let path = cwd.join(query);
        if path.try_exists()? {
            ensure!(path.is_file(), "not a regular file");
            return Ok(Some(file(path)));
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
    Ok(path.map(file))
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
