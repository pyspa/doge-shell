//! Query the shell's command namespace without executing the operand.
use crate::{ShellProxy, shell_capabilities::CommandMatch};
use dsh_types::{Context, ExitStatus};

/// Number of leading words consumed by executable `command [--] NAME`
/// prefixes. Leave query options for the builtin, including nested queries.
pub fn command_prefix_len(argv: &[String]) -> usize {
    let mut start = 0;
    while argv.get(start).is_some_and(|s| s == "command") {
        let Some(next) = argv.get(start + 1) else {
            break;
        };
        if next == "--" {
            if start + 2 >= argv.len() {
                break;
            }
            start += 2;
        } else if next.starts_with('-') {
            break;
        } else {
            start += 1;
        }
    }
    start
}

pub fn query(ctx: &Context, args: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let command = args[0] == "command";
    let mut names = &args[1..];
    let mut all = false;
    let mut terse = false;
    let usage = if command {
        "command [-v | -V] [--] NAME..."
    } else {
        "type [-a] [--] NAME..."
    };
    match names.first().map(String::as_str) {
        Some("-v" | "-V") if command => {
            terse = names[0] == "-v";
            names = &names[1..];
        }
        Some("-a") if !command => {
            all = true;
            names = &names[1..];
        }
        Some("-h" | "--help") => {
            return ExitStatus::ExitedWith(i32::from(ctx.write_stdout(usage).is_err()));
        }
        _ if command => names = &[],
        _ => {}
    }
    if names.first().is_some_and(|s| s == "--") {
        names = &names[1..];
    } else if names.first().is_some_and(|s| s.starts_with('-')) {
        names = &[];
    }
    if names.is_empty() {
        let _ = ctx.write_stderr(&format!("Usage: {usage}"));
        return ExitStatus::ExitedWith(2);
    }
    let mut failed = false;
    for name in names {
        let matches = proxy.command_matches(name, all);
        if matches.is_empty() {
            failed = true;
            if !terse {
                let _ = ctx.write_stderr(&format!("{}: {name}: not found", args[0]));
            }
        }
        for item in matches {
            let line = match item {
                CommandMatch::Alias(value) => {
                    let quoted = dsh_types::text::quote_shell_word(&value);
                    if terse {
                        format!("alias {name}={quoted}")
                    } else {
                        format!("{name} is aliased to {quoted}")
                    }
                }
                CommandMatch::External(path) if terse => path,
                _ if terse => name.clone(),
                CommandMatch::Builtin => format!("{name} is a shell builtin"),
                CommandMatch::Lisp => format!("{name} is an exported Lisp function"),
                CommandMatch::External(path) => format!("{name} is {path}"),
            };
            if ctx.write_stdout(&line).is_err() {
                return ExitStatus::ExitedWith(1);
            }
        }
    }
    ExitStatus::ExitedWith(i32::from(failed))
}
