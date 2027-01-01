//! Change to a local repository selected from rrc.

use crate::{ShellProxy, repository_picker};
use anyhow::{Context as _, Result};
use dsh_types::{Context, ExitStatus};

pub(crate) const USAGE: &str = "Usage: gcd [--] [query]
       gcd --list
       gcd -h | --help
Select a directory from rrc list. Enter changes directory, Esc cancels.
Use --list to print the paths without opening the picker.";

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
    if let Some(path) = repository_picker::pick(ctx, proxy, args, "gcd> ", USAGE)? {
        proxy
            .changepwd(&path)
            .with_context(|| format!("changing directory to {path}"))?;
    }
    Ok(())
}
