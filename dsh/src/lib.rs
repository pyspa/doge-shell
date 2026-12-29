//! doge-shell crate root: module map, startup entry point (`lib_main`), and
//! the normal-exit error type threaded through the whole eval path.
//!
//! Process bootstrap (tracing, panic handler, startup background tasks) is
//! in `bootstrap`; CLI parsing and run-mode selection in `cli`; the four
//! ways a process can run (interactive, `-c`, `-l`, notebook) plus `Context`
//! construction in `run_modes`; `import`/`completion` subcommand handlers in
//! `subcommands`.

// doge-shell targets exactly two platforms. `#[cfg(not(target_os = "macos"))]`
// arms across the tree are written to mean "Linux"; this is what makes that
// reading true instead of merely usual.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
compile_error!("doge-shell supports Linux and macOS only");

use std::process::ExitCode;

pub mod agent_lifecycle;
pub mod ai_features;
mod ai_task_input;
pub mod argument_explainer;
#[doc(hidden)]
pub mod background_task;
pub mod blocks_ui;
mod bootstrap;
mod cli;
pub mod command_palette;
pub mod command_suggestion;
pub mod command_timing;
pub mod completion;
pub mod cron;
pub mod db;
pub mod detached_child;
pub mod direnv;
pub mod dirs;
pub mod environment;
pub mod errors;
pub mod git_context;
pub mod github;
pub mod history;
pub mod history_import;
pub mod input;
pub mod lisp;
// pub mod notebook;
pub mod output_schema;
pub mod parser;
#[doc(hidden)]
pub mod perf_probes;
pub mod process;
pub mod prompt;
pub mod proxy;
pub mod repl;
mod run_modes;
pub mod safety;
pub mod secrets;
pub mod shell;
pub mod snippet;
mod stream_mask;
mod subcommands;
pub mod suggestion;
pub mod terminal;
pub mod utils;

pub use bootstrap::{init_tracing, setup_panic_handler};
pub use cli::{Cli, SubCommand};
pub use run_modes::{
    create_context, create_context_for_command, execute_command, execute_lisp, run_interactive,
    run_shell,
};
pub use subcommands::{handle_completion_command, handle_import_command};

#[cfg(test)]
pub(crate) fn test_env_lock() -> parking_lot::MutexGuard<'static, ()> {
    static LOCK: std::sync::LazyLock<parking_lot::Mutex<()>> =
        std::sync::LazyLock::new(|| parking_lot::Mutex::new(()));
    LOCK.lock()
}

/// Restores one process-global variable on drop, for tests that plant a
/// stale process-only value to prove a runtime consumer ignores it.
///
/// Every test using this holds `test_env_lock()` while the guard is alive,
/// so the planted value cannot leak into a concurrently running test.
#[cfg(test)]
pub(crate) struct ProcessEnvGuard {
    key: &'static str,
    previous: Option<String>,
}

#[cfg(test)]
impl ProcessEnvGuard {
    pub(crate) fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var(key).ok();
        // SAFETY: the caller holds `test_env_lock()`, the crate's single
        // serialization mechanism for process-global mutation.
        unsafe { std::env::set_var(key, value) };
        Self { key, previous }
    }

    /// Plant a decoy directory at the FRONT of the process `PATH` while
    /// keeping the runner's own `PATH` behind it.
    ///
    /// A plain `set("PATH", dir)` hides the system tools (`sh`, `sleep`)
    /// that unrelated tests spawn bare in parallel threads, flaking them
    /// with `ENOENT`. Prepending keeps those resolvable while the decoy
    /// still shadows same-named system tools, so "logical wins over
    /// process" and "process-only is invisible" assertions keep their
    /// discriminating power. The caller must still hold `test_env_lock()`.
    pub(crate) fn prepend_path(dir: &std::path::Path) -> Self {
        let previous = std::env::var_os("PATH");
        let mut entries = vec![dir.as_os_str().to_owned()];
        if let Some(previous) = &previous {
            entries.extend(std::env::split_paths(previous).map(|p| p.into_os_string()));
        }
        let joined = std::env::join_paths(entries).expect("test PATH must join");
        // SAFETY: same lock discipline as `set` above.
        unsafe { std::env::set_var("PATH", joined) };
        Self {
            key: "PATH",
            previous: previous.map(|v| v.to_string_lossy().into_owned()),
        }
    }
}

#[cfg(test)]
impl Drop for ProcessEnvGuard {
    fn drop(&mut self) {
        // SAFETY: same lock as `set` above.
        unsafe {
            if let Some(value) = &self.previous {
                std::env::set_var(self.key, value);
            } else {
                std::env::remove_var(self.key);
            }
        }
    }
}

/// Custom error type representing normal exit
#[derive(Debug)]
pub enum ShellExit {
    Normal,
    CtrlC,
    ExitCommand,
}

impl std::fmt::Display for ShellExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShellExit::Normal => write!(f, "Normal exit"),
            ShellExit::CtrlC => write!(f, "Exit by Ctrl+C"),
            ShellExit::ExitCommand => write!(f, "Exit by exit command"),
        }
    }
}

impl std::error::Error for ShellExit {}

pub fn lib_main() -> ExitCode {
    use clap::Parser;
    let cli = cli::Cli::parse();
    // The syntax checker needs neither a writable log directory nor a runtime.
    if let Some(file) = &cli.check {
        return run_modes::check_input(file, cli.command.as_deref());
    }
    let background_worker = cli.background_worker;
    if !background_worker
        && !cli.private
        && let Err(err) = init_tracing()
    {
        eprintln!("Failed to initialize tracing: {err}");
        return ExitCode::FAILURE;
    }

    install_panic_hook(background_worker, cli.private);

    let invocation = run_modes::Invocation::from_cli(cli);
    let rt = match bootstrap::build_runtime(invocation.interactive_input) {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("Failed to create Tokio runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    rt.block_on(run_modes::run_with_cli(invocation))
}

fn install_panic_hook(background_worker: bool, private: bool) {
    if background_worker {
        std::panic::set_hook(Box::new(|_| {
            use std::io::Write;
            let _ = writeln!(std::io::stderr().lock(), "background worker failed");
        }));
    } else if private {
        std::panic::set_hook(Box::new(|_| {
            use std::io::Write;
            let _ = crossterm::terminal::disable_raw_mode();
            let _ = writeln!(std::io::stderr().lock(), "dogesh: panic in private mode");
        }));
    } else {
        setup_panic_handler();
    }
}

#[cfg(test)]
mod panic_tests {
    use super::install_panic_hook;
    #[test]
    fn stability_panic_hooks() {
        use std::process::{Command, Stdio};
        const CHILD: &str = "DOGESH_TEST_PANIC_CHILD";
        if let Ok(mode) = std::env::var(CHILD) {
            install_panic_hook(mode == "worker", mode == "private");
            assert!(std::thread::spawn(|| panic!("hook probe")).join().is_err());
            return;
        }
        let root = tempfile::tempdir().unwrap();
        for mode in ["worker", "private", "shell"] {
            for broken in [true, false] {
                let mut cmd = Command::new(std::env::current_exe().unwrap());
                cmd.args([
                    "--exact",
                    "panic_tests::stability_panic_hooks",
                    "--nocapture",
                ])
                .current_dir(root.path())
                .env(CHILD, mode)
                .env("HOME", root.path())
                .env("XDG_STATE_HOME", root.path())
                .stdin(Stdio::null());
                if broken {
                    let (r, w) = std::io::pipe().unwrap();
                    drop(r);
                    cmd.stderr(Stdio::from(w));
                }
                let child = cmd.output().unwrap();
                if mode == "private" {
                    assert!(!root.path().join("dogesh/panic.log").exists());
                    assert!(!root.path().join("dogesh/debug.log").exists());
                }
                assert!(
                    child.status.success(),
                    "{mode} broken={broken}: {:?}",
                    child.status
                );
                if !broken {
                    let message = String::from_utf8_lossy(&child.stderr);
                    if mode == "worker" {
                        assert_eq!(message, "background worker failed\n");
                    } else if mode == "private" {
                        assert_eq!(message, "dogesh: panic in private mode\n");
                    } else {
                        assert!(
                            message.contains(
                                "=== doge-shell PANIC ===\nMessage: hook probe\nLocation: "
                            )
                        );
                    }
                }
            }
        }
    }
}
