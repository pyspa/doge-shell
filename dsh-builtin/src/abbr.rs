use super::{CoreShellAction, ShellProxy};
use crate::capability::ExecutionCapability;
use dsh_types::{Context, ExitStatus};

pub(crate) const ABBR_USAGE: &str = "Usage: abbr [name]
       abbr -a|--add [--command <command>] <name> <expansion>
       abbr -e|--erase [--command <command>] <name>
       abbr -l|--list|-s|--show
       abbr -h|--help";

/// Built-in abbr command description
pub fn description() -> &'static str {
    "Manage abbreviations that expand when typed"
}

/// Built-in abbr command implementation
/// Manages shell abbreviations with support for setting, listing, and removing abbreviations
/// Integrates with the Lisp-based abbreviation system and provides real-time expansion
///
/// Usage:
///   abbr -a name expansion    - Add abbreviation
///   abbr -e name             - Erase abbreviation  
///   abbr -l                  - List all abbreviations
///   abbr -s                  - Show all abbreviations (same as -l)
///   abbr name                - Show specific abbreviation
pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let args = &argv[1..];
    match args {
        [] => dispatch(ctx, proxy, CoreShellAction::AbbrList, argv),
        [flag] if matches!(flag.as_str(), "-h" | "--help") => {
            let _ = ctx.write_stdout(ABBR_USAGE);
            ExitStatus::ExitedWith(0)
        }
        [flag] if matches!(flag.as_str(), "-l" | "--list" | "-s" | "--show") => {
            dispatch(ctx, proxy, CoreShellAction::AbbrList, argv)
        }
        [op, rest @ ..] if matches!(op.as_str(), "-a" | "--add") => match rest {
            [flag, scope, name, expansion @ ..] if flag == "--command" && !expansion.is_empty() => {
                add_command_abbreviation(ctx, scope, name, &expansion.join(" "), proxy)
            }
            [name, expansion @ ..] if name != "--command" && !expansion.is_empty() => {
                add_abbreviation(ctx, name, &expansion.join(" "), proxy)
            }
            _ => usage_error(ctx),
        },
        [op, rest @ ..] if matches!(op.as_str(), "-e" | "--erase") => match rest {
            [name] => remove_abbreviation(ctx, name, proxy),
            [flag, scope, name] if flag == "--command" => dispatch(
                ctx,
                proxy,
                CoreShellAction::AbbrEraseScoped,
                vec![scope.clone(), name.clone()],
            ),
            _ => usage_error(ctx),
        },
        [name] => show_specific_abbreviation(ctx, name, proxy),
        _ => usage_error(ctx),
    }
}

fn usage_error(ctx: &Context) -> ExitStatus {
    let _ = ctx.write_stderr(ABBR_USAGE);
    ExitStatus::ExitedWith(1)
}

fn add_command_abbreviation(
    ctx: &Context,
    command_scope: &str,
    name: &str,
    expansion: &str,
    proxy: &mut dyn ShellProxy,
) -> ExitStatus {
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        let _ = ctx.write_stderr("abbr: invalid abbreviation name (cannot contain spaces)");
        return ExitStatus::ExitedWith(1);
    }
    let action_argv = vec![
        "abbr-command".to_string(),
        command_scope.to_string(),
        name.to_string(),
        expansion.to_string(),
    ];
    match proxy.dispatch_core(ctx, CoreShellAction::AbbrCommand, action_argv) {
        Ok(()) => {
            let _ = ctx.write_stdout(&format!(
                "Added abbreviation for {command_scope}: {name} → {expansion}"
            ));
            ExitStatus::ExitedWith(0)
        }
        Err(err) => {
            let _ = ctx.write_stderr(&format!("abbr: {err}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

fn dispatch(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    action: CoreShellAction,
    argv: Vec<String>,
) -> ExitStatus {
    match proxy.dispatch_core(ctx, action, argv) {
        Ok(()) => ExitStatus::ExitedWith(0),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("abbr: {err}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

/// Show a specific abbreviation
fn show_specific_abbreviation(ctx: &Context, name: &str, proxy: &mut dyn ShellProxy) -> ExitStatus {
    if let Some(expansion) = proxy.get_abbr(name) {
        ctx.write_stdout(&format!("abbr {name} '{expansion}'")).ok();
        ExitStatus::ExitedWith(0)
    } else {
        ctx.write_stderr(&format!("abbr: no abbreviation named '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

/// Add a new abbreviation
fn add_abbreviation(
    ctx: &Context,
    name: &str,
    expansion: &str,
    proxy: &mut dyn ShellProxy,
) -> ExitStatus {
    // Validate abbreviation name (no spaces, special characters)
    if name.is_empty() || name.contains(' ') || name.contains('\t') {
        ctx.write_stderr("abbr: invalid abbreviation name (cannot contain spaces)")
            .ok();
        return ExitStatus::ExitedWith(1);
    }

    proxy.add_abbr(name.to_string(), expansion.to_string());
    ctx.write_stdout(&format!("Added abbreviation: {name} → {expansion}"))
        .ok();
    ExitStatus::ExitedWith(0)
}

/// Remove an abbreviation
fn remove_abbreviation(ctx: &Context, name: &str, proxy: &mut dyn ShellProxy) -> ExitStatus {
    if proxy.remove_abbr(name) {
        ctx.write_stdout(&format!("Removed abbreviation: {name}"))
            .ok();
        ExitStatus::ExitedWith(0)
    } else {
        ctx.write_stderr(&format!("abbr: no abbreviation named '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestShellProxy;
    type MockShellProxy = TestShellProxy;

    #[test]
    fn test_add_abbreviation() {
        use nix::unistd::getpid;
        let mut proxy = MockShellProxy::default();
        let pid = getpid();
        let pgid = pid;
        let ctx = Context::new_safe(pid, pgid, false);

        let result = add_abbreviation(&ctx, "gco", "git checkout", &mut proxy);
        assert_eq!(result, ExitStatus::ExitedWith(0));
        assert_eq!(proxy.get_abbr("gco"), Some("git checkout".to_string()));
    }

    #[test]
    fn test_remove_abbreviation() {
        use nix::unistd::getpid;
        let mut proxy = MockShellProxy::default();
        proxy.add_abbr("gco".to_string(), "git checkout".to_string());
        let pid = getpid();
        let pgid = pid;
        let ctx = Context::new_safe(pid, pgid, false);

        let result = remove_abbreviation(&ctx, "gco", &mut proxy);
        assert_eq!(result, ExitStatus::ExitedWith(0));
        assert_eq!(proxy.get_abbr("gco"), None);
    }

    #[test]
    fn test_invalid_abbreviation_name() {
        use nix::unistd::getpid;
        let mut proxy = MockShellProxy::default();
        let pid = getpid();
        let pgid = pid;
        let ctx = Context::new_safe(pid, pgid, false);

        let result = add_abbreviation(&ctx, "invalid name", "command", &mut proxy);
        assert_eq!(result, ExitStatus::ExitedWith(1));
    }

    #[test]
    fn test_erase_without_name_reports_usage_for_both_option_forms() {
        use nix::unistd::getpid;
        for option in ["-e", "--erase"] {
            let mut proxy = MockShellProxy::default();
            let pid = getpid();
            let ctx = Context::new_safe(pid, pid, false);

            let status = command(
                &ctx,
                vec!["abbr".to_string(), option.to_string()],
                &mut proxy,
            );
            assert_eq!(status, ExitStatus::ExitedWith(1), "option: {option}");
        }
    }

    #[test]
    fn command_scoped_form_uses_typed_core_action() {
        use nix::unistd::getpid;
        let mut proxy = MockShellProxy {
            allow_dispatch: true,
            ..Default::default()
        };
        let pid = getpid();
        let ctx = Context::new_safe(pid, pid, false);
        let status = command(
            &ctx,
            vec![
                "abbr".to_string(),
                "--add".to_string(),
                "--command".to_string(),
                "git".to_string(),
                "co".to_string(),
                "checkout".to_string(),
            ],
            &mut proxy,
        );
        assert_eq!(status, ExitStatus::ExitedWith(0));
        assert_eq!(
            proxy.dispatched,
            vec![(
                "abbr-command".to_string(),
                vec![
                    "abbr-command".to_string(),
                    "git".to_string(),
                    "co".to_string(),
                    "checkout".to_string()
                ]
            )]
        );
    }
}
