use super::ShellProxy;
use crate::text::truncate_preview;
use dsh_types::{Context, ExitStatus};
use std::borrow::Cow;
use tabled::{Table, Tabled};

struct BookmarkEntry {
    name: String,
    command: String,
    use_count: i64,
}

impl Tabled for BookmarkEntry {
    const LENGTH: usize = 3;

    fn fields(&self) -> Vec<Cow<'_, str>> {
        vec![
            Cow::Borrowed(self.name.as_str()),
            Cow::Borrowed(self.command.as_str()),
            Cow::Owned(self.use_count.to_string()),
        ]
    }

    fn headers() -> Vec<Cow<'static, str>> {
        vec![
            Cow::Borrowed("name"),
            Cow::Borrowed("command"),
            Cow::Borrowed("uses"),
        ]
    }
}

/// Built-in bookmark command description
pub fn description() -> &'static str {
    "Manage command bookmarks"
}

/// Built-in bookmark command implementation
/// Manages command bookmarks for quick access to frequently used commands
///
/// Usage:
///   bookmark add <name> [command]  - Add bookmark (uses last command if omitted)
///   bookmark remove <name>         - Remove a bookmark
///   bookmark list                  - List all bookmarks
///   bookmark run <name>            - Run a bookmark
///   bookmark <name>                - Show bookmark details
pub fn command(ctx: &Context, argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    match argv.len() {
        1 => list_all_bookmarks(ctx, proxy),

        2 => {
            let arg = &argv[1];
            match arg.as_str() {
                "list" | "-l" | "--list" => list_all_bookmarks(ctx, proxy),
                "help" | "-h" | "--help" => show_help(ctx),
                _ => show_specific_bookmark(ctx, arg, proxy),
            }
        }

        3 => {
            let subcommand = &argv[1];
            let name = &argv[2];

            match subcommand.as_str() {
                "remove" | "rm" | "-r" => remove_bookmark(ctx, name, proxy),
                "run" | "exec" | "-x" => run_bookmark(ctx, name, proxy),
                "add" | "-a" => {
                    // bookmark add <name> - use last command
                    if let Some(last_cmd) = proxy.get_last_command() {
                        add_bookmark(ctx, name, &last_cmd, proxy)
                    } else {
                        ctx.write_stderr("bookmark: no command in history").ok();
                        ExitStatus::ExitedWith(1)
                    }
                }
                _ => {
                    ctx.write_stderr(&format!("bookmark: unknown subcommand '{subcommand}'"))
                        .ok();
                    let _ = show_help(ctx);
                    ExitStatus::ExitedWith(1)
                }
            }
        }

        _ => {
            if argv.len() >= 4 && (argv[1] == "add" || argv[1] == "-a") {
                let name = &argv[2];
                let command = dsh_types::text::saved_shell_command(&argv[3..]);
                add_bookmark(ctx, name, &command, proxy)
            } else {
                ctx.write_stderr("bookmark: invalid arguments").ok();
                let _ = show_help(ctx);
                ExitStatus::ExitedWith(1)
            }
        }
    }
}

fn show_help(ctx: &Context) -> ExitStatus {
    let help = r#"Usage: bookmark <subcommand> [arguments]

Subcommands:
  add <name> [command]    Add a bookmark (uses last command if omitted)
  remove <name>           Remove a bookmark (aliases: rm, -r)
  list                    List all bookmarks (aliases: -l, --list)
  run <name>              Run a bookmark (aliases: exec, -x)
  <name>                  Show bookmark details

Examples:
  bookmark add deploy                       # Bookmark last command as "deploy"
  bookmark add test "cargo test --all"      # Bookmark with explicit command
  bookmark run deploy
  bookmark list"#;
    ctx.write_stdout(help).ok();
    ExitStatus::ExitedWith(0)
}

fn list_all_bookmarks(ctx: &Context, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let bookmarks = match proxy.try_list_bookmarks() {
        Ok(value) => value,
        Err(error) => return database_error(ctx, error),
    };

    if bookmarks.is_empty() {
        ctx.write_stdout(
            "No bookmarks defined. Use 'bookmark add <name> [command]' to create one.",
        )
        .ok();
        return ExitStatus::ExitedWith(0);
    }

    let entries: Vec<BookmarkEntry> = bookmarks
        .into_iter()
        .map(|b| BookmarkEntry {
            name: b.0,
            command: truncate_preview(&b.1, 47),
            use_count: b.2,
        })
        .collect();

    let table = Table::new(entries).to_string();
    ctx.write_stdout(&table).ok();
    ExitStatus::ExitedWith(0)
}

fn show_specific_bookmark(ctx: &Context, name: &str, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let entry = match proxy.try_get_bookmark(name) {
        Ok(value) => value,
        Err(error) => return database_error(ctx, error),
    };
    if let Some((cmd, use_count)) = entry {
        ctx.write_stdout(&format!("Name: {}", name)).ok();
        ctx.write_stdout(&format!("Command: {}", cmd)).ok();
        ctx.write_stdout(&format!("Uses: {}", use_count)).ok();
        ExitStatus::ExitedWith(0)
    } else {
        ctx.write_stderr(&format!("bookmark: no bookmark named '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

fn add_bookmark(
    ctx: &Context,
    name: &str,
    command: &str,
    proxy: &mut dyn ShellProxy,
) -> ExitStatus {
    if name.is_empty() || name.contains(' ') || name.contains('\t') {
        ctx.write_stderr("bookmark: invalid name (cannot contain spaces)")
            .ok();
        return ExitStatus::ExitedWith(1);
    }

    if command.is_empty() {
        ctx.write_stderr("bookmark: command cannot be empty").ok();
        return ExitStatus::ExitedWith(1);
    }

    let entry = match proxy.try_get_bookmark(name) {
        Ok(value) => value,
        Err(error) => return database_error(ctx, error),
    };
    if entry.is_some() {
        ctx.write_stderr(&format!(
            "bookmark: '{name}' already exists. Use 'bookmark remove {name}' first."
        ))
        .ok();
        return ExitStatus::ExitedWith(1);
    }

    if proxy.add_bookmark(name.to_string(), command.to_string()) {
        ctx.write_stdout(&format!("✓ Added bookmark: {} = {}", name, command))
            .ok();
        ExitStatus::ExitedWith(0)
    } else {
        ctx.write_stderr(&format!("bookmark: failed to add '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

fn remove_bookmark(ctx: &Context, name: &str, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let removed = match proxy.try_remove_bookmark(name) {
        Ok(value) => value,
        Err(error) => return database_error(ctx, error),
    };
    if removed {
        ctx.write_stdout(&format!("✓ Removed bookmark: {name}"))
            .ok();
        ExitStatus::ExitedWith(0)
    } else {
        ctx.write_stderr(&format!("bookmark: no bookmark named '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

fn run_bookmark(ctx: &Context, name: &str, proxy: &mut dyn ShellProxy) -> ExitStatus {
    let entry = match proxy.try_get_bookmark(name) {
        Ok(value) => value,
        Err(error) => return database_error(ctx, error),
    };
    if let Some((command, _)) = entry {
        proxy.record_bookmark_use(name);
        ctx.write_stdout(&format!("▶ Running: {}", command)).ok();
        match crate::dispatch_shell_command(ctx, proxy, command) {
            Ok(_) => ExitStatus::ExitedWith(0),
            Err(e) => {
                ctx.write_stderr(&format!("bookmark: execution failed: {e}"))
                    .ok();
                ExitStatus::ExitedWith(1)
            }
        }
    } else {
        ctx.write_stderr(&format!("bookmark: no bookmark named '{name}'"))
            .ok();
        ExitStatus::ExitedWith(1)
    }
}

fn database_error(ctx: &Context, error: anyhow::Error) -> ExitStatus {
    let _ = ctx.write_stderr(&format!("bookmark: cannot access database: {error}"));
    ExitStatus::ExitedWith(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestShellProxy;

    fn bookmark_proxy() -> TestShellProxy {
        TestShellProxy {
            last_command: Some("echo test".to_string()),
            allow_dispatch: true,
            ..TestShellProxy::default()
        }
    }

    #[test]
    fn test_add_bookmark() {
        use nix::unistd::getpid;
        let mut proxy = bookmark_proxy();
        let pid = getpid();
        let ctx = Context::new_safe(pid, pid, false);

        let result = add_bookmark(&ctx, "test", "echo hello", &mut proxy);
        assert_eq!(result, ExitStatus::ExitedWith(0));
        assert!(proxy.get_bookmark("test").is_some());
    }

    #[test]
    fn test_remove_bookmark() {
        use nix::unistd::getpid;
        let mut proxy = bookmark_proxy();
        proxy.add_bookmark("test".to_string(), "echo hello".to_string());

        let pid = getpid();
        let ctx = Context::new_safe(pid, pid, false);

        let result = remove_bookmark(&ctx, "test", &mut proxy);
        assert_eq!(result, ExitStatus::ExitedWith(0));
        assert!(proxy.get_bookmark("test").is_none());
    }

    #[test]
    fn test_run_bookmark_dispatches_shell_command_without_duplicate_sh() {
        use nix::unistd::getpid;
        let mut proxy = bookmark_proxy();
        proxy.add_bookmark("test".to_string(), "echo hello".to_string());
        let pid = getpid();
        let ctx = Context::new_safe(pid, pid, false);

        let result = run_bookmark(&ctx, "test", &mut proxy);

        assert_eq!(result, ExitStatus::ExitedWith(0));
        assert_eq!(
            proxy.dispatched,
            vec![(
                "sh".to_string(),
                vec!["-c".to_string(), "echo hello".to_string()]
            )]
        );
    }
}
