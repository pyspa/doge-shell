use super::{CoreShellAction, ShellProxy, interactive_input};
use crate::capability::ExecutionCapability;
use dsh_types::{Context, ExitStatus};

/// Built-in lisp command description
pub fn description() -> &'static str {
    "Evaluate a Lisp expression or enter the interactive Lisp prompt"
}

/// Evaluate one expression, or let the shell run its Lisp editor on the terminal.
pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    if argv.len() < 2 && !interactive_input::can_read_terminal_events(ctx) {
        ctx.write_stderr("lisp: missing s-expression").ok();
        return ExitStatus::ExitedWith(1);
    }
    match proxy.dispatch_core(ctx, CoreShellAction::Lisp, argv) {
        Ok(_) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("lisp: {err}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Built-in lisp-run command implementation
/// Executes Lisp scripts from files or runs Lisp code in batch mode
/// Provides error handling for Lisp execution failures
pub fn run(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match proxy.dispatch_core(ctx, CoreShellAction::LispRun, argv) {
        Ok(_) => ExitStatus::ExitedWith(0),
        // Return error status if Lisp execution fails
        _ => ExitStatus::ExitedWith(1),
    }
}
