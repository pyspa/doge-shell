use crate::{CoreShellAction, ShellProxy};
use dsh_types::{Context, ExitStatus};

pub const USAGE: &str = "Usage: resume [--cd | --list] [--] [query]
Choose a recent working directory and restore its last command for editing.
Enter selects, Esc cancels. Ctrl+x r opens the same picker.
--cd changes directory only. --list prints matching entries without selecting.";

pub(crate) fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match proxy.dispatch_core_action(ctx, CoreShellAction::Resume, argv) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("resume: {err:#}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Navigation should not replace the last work done in the source directory.
pub fn is_navigation(command: &str) -> bool {
    let mut words = command.split_whitespace();
    match words.next() {
        Some("resume" | "cd" | "pushd" | "popd" | "z" | "gcd" | "cdf" | "exit" | "pj") => true,
        Some("pm") => matches!(words.next(), Some("jump" | "work")),
        Some("gwt") => crate::gwt::changes_directory(&words.collect::<Vec<_>>()),
        _ => false,
    }
}
