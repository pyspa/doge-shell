//! The ways a `dsh` process can run: interactive REPL, `-c <command>`,
//! `-l <lisp>`, `lisp <file>`, and the subcommand dispatch in `run_shell`
//! that precedes all of them. `Context` construction (`create_context`/`create_context_for_command`)
//! lives here too since each run mode builds its own.
use crate::agent_lifecycle;
use crate::bootstrap::{StartupBackgroundTasks, spawn_herdr_shutdown_signal_watcher};
use crate::cli::{Cli, RunMode, SubCommand};
use crate::environment::Environment;
use crate::errors::display_user_error;
use crate::lisp::Value;
use crate::parser::check::{SHELL_WHITESPACE, ScriptInput};
use crate::repl::Repl;
use crate::shell::Shell;
use crate::subcommands::{handle_completion_command, handle_import_command};
use clap::Parser;
use dsh_types::Context;
use nix::unistd::isatty;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tracing::debug;

pub(crate) fn check_input(file: &Path, command: Option<&[String]>) -> ExitCode {
    let (label, source) = match command {
        Some([script]) if file == Path::new("-") => ("-c".into(), Ok(script.clone())),
        Some(_) => {
            eprintln!("dogesh: use --check [FILE] or --check -c TEXT");
            return ExitCode::from(2);
        }
        None if file == Path::new("-") => ("stdin".into(), io::read_to_string(io::stdin())),
        None => (file.display().to_string(), std::fs::read_to_string(file)),
    };
    let source = match source {
        Ok(text) => text,
        Err(err) => {
            eprintln!("dogesh: {label}: {err}");
            return ExitCode::FAILURE;
        }
    };
    match crate::shell::parse::check_input(&source, command.is_some()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{label}:{err}");
            ExitCode::from(2)
        }
    }
}

pub async fn run_shell() -> ExitCode {
    run_with_cli(Invocation::from_cli(Cli::parse())).await
}

/// Resolve the session once so runtime sizing and shell startup agree even
/// when a one-shot command or a re-exec helper inherits a terminal.
pub(crate) struct Invocation {
    cli: Cli,
    run_mode: RunMode,
    pub(crate) interactive_input: bool,
}

impl Invocation {
    pub(crate) fn from_cli(cli: Cli) -> Self {
        Self::new(cli, isatty(io::stdin().as_fd()).unwrap_or(false))
    }

    fn new(cli: Cli, stdin_is_tty: bool) -> Self {
        let run_mode = RunMode::from_cli(&cli);
        let interactive_input = stdin_is_tty
            && cli.internal_exec_fd.is_none()
            && cli.subcommand.is_none()
            && run_mode.needs_interactive_services();
        Self {
            cli,
            run_mode,
            interactive_input,
        }
    }
}

/// A launcher can change cwd without updating PWD. Keep a valid logical
/// path through symlinks, but never export a stale or lossy directory name.
fn initialize_pwd(env: &mut Environment) {
    use std::os::unix::fs::MetadataExt;

    if let Some(pwd) = env.get_var("PWD")
        && Path::new(&pwd).is_absolute()
        && !pwd.split('/').any(|part| matches!(part, "." | ".."))
        && let (Ok(inherited), Ok(actual)) = (std::fs::metadata(&pwd), std::fs::metadata("."))
        && (inherited.dev(), inherited.ino()) == (actual.dev(), actual.ino())
    {
        return;
    }
    match std::env::current_dir()
        .ok()
        .and_then(|cwd| cwd.into_os_string().into_string().ok())
    {
        Some(pwd) => env.set_and_export_shell_var("PWD".into(), pwd),
        None => env.unset_shell_var("PWD"),
    }
}

pub(crate) async fn run_with_cli(invocation: Invocation) -> ExitCode {
    let Invocation {
        cli,
        run_mode,
        interactive_input,
    } = invocation;
    // Internal re-exec helper (background builtins, isolated subshells).
    // Runs before everything: no config.lisp, no history, no MCP, no
    // notebook, no lifecycle activation. The helper is an execution detail
    // of the parent session, not a new interactive agent.
    if let Some(exec_fd) = cli.internal_exec_fd {
        let fds = crate::process::reexec::InternalHelperFds {
            launch_gate: cli.internal_launch_gate_fd,
            launch_ready: cli.internal_launch_ready_fd,
            request: exec_fd,
            status: cli.internal_status_fd,
        };
        return crate::process::reexec::run_internal_helper(fds).await;
    }

    if let Some(file) = &cli.check {
        return check_input(file, cli.command.as_deref());
    }

    // Handle subcommands
    if let Some(subcommand) = &cli.subcommand {
        match subcommand {
            SubCommand::Import { shell, path } => {
                return handle_import_command(shell, path.as_deref());
            }
            SubCommand::Completion {
                command,
                output,
                force,
            } => {
                return handle_completion_command(command.clone(), output.clone(), *force).await;
            }
            // `lisp <file>` runs through the normal one-shot shell
            // initialization below (Environment, Shell, config.lisp) via
            // `RunMode::LispFile`, so it is not returned here.
            SubCommand::Lisp { .. } => {}
        }
    }

    let env = Environment::new();
    initialize_pwd(&mut env.write());
    if let RunMode::Command {
        argv0, positional, ..
    }
    | RunMode::LispFile {
        argv0, positional, ..
    } = &run_mode
    {
        let mut env = env.write();
        env.invocation.argv0.clone_from(argv0);
        env.invocation.positional.clone_from(positional);
    }
    env.write().invocation.interactive = interactive_input;
    env.write().invocation.private = cli.private;
    let mut shell = Shell::new(env);
    shell.reject_chat_shortcuts = !interactive_input && !cli.allow_chat;
    shell.allow_saved_history_query = !cli.private && matches!(run_mode, RunMode::Command { .. });
    let mut startup_tasks = StartupBackgroundTasks::default();

    if cli.private && run_mode.needs_interactive_services() {
        // Startup placeholders can query the saved database while loading.
        // Use detached stores with no loader, writer, or Atuin dual writes.
        shell.cmd_history = Some(Default::default());
        shell.path_history = Some(Default::default());
    } else if run_mode.needs_interactive_services() {
        // Initialize command history (Async)
        let cmd_history = std::sync::Arc::new(parking_lot::Mutex::new(
            crate::history::History::new_for_startup(),
        ));
        shell.cmd_history = Some(cmd_history.clone());

        startup_tasks.push_loader(std::thread::spawn(move || {
            match crate::history::History::from_file(crate::history::COMMAND_HISTORY_NAME) {
                Ok(mut history) => {
                    prepare_command_history(&mut history);
                    publish_command_history(&cmd_history, history);
                }
                Err(e) => {
                    fail_command_history_initialization(&cmd_history);
                    tracing::warn!("Failed to load command history: {}", e);
                }
            }
        }));

        // A short script can finish before a background load publishes its
        // database. Bind the writer before the first cd in that case.
        let path_history = std::sync::Arc::new(parking_lot::Mutex::new(
            crate::history::FrecencyHistory::new_for_startup(),
        ));
        shell.path_history = Some(path_history.clone());

        let open_history = if interactive_input {
            crate::history::FrecencyHistory::from_file
        } else {
            // Bind the database synchronously, but defer reading and sorting
            // the saved paths until a script actually queries them.
            crate::history::FrecencyHistory::for_script
        };
        let load_directory_history = move || match open_history("dsh_directory_history") {
            Ok(mut history) => {
                history.start_background_writer();
                path_history.lock().install_startup_history(history);
            }
            Err(e) => {
                path_history.lock().end_startup_initialization();
                tracing::warn!("Failed to load directory history: {}", e);
            }
        };
        if interactive_input {
            startup_tasks.push_loader(std::thread::spawn(load_directory_history));
        } else {
            load_directory_history();
        }
    }

    // Notebook setup remains independent from the execution mode for CLI
    // compatibility: `--notebook file -c ...` and `--notebook file -l ...`
    // historically opened the notebook before running the one-shot command.
    if let Some(notebook_path) = cli.notebook.as_deref() {
        if let Err(e) = shell.open_notebook(PathBuf::from(notebook_path)) {
            eprintln!("Error opening notebook {notebook_path}: {e:#}");
            return ExitCode::FAILURE;
        }
        println!("Notebook Mode Active.");
    }

    // Load config.lisp to initialize aliases, variables, and other settings
    // Enable startup mode to prevent blocking MCP server connections
    shell.environment.write().startup_mode = true;
    if !cli.no_config {
        use dsh_builtin::effective_config::ConfigLoadStatus;
        let engine = shell.lisp_engine.borrow();
        if let Err(e) = engine.run_config_lisp()
            && engine
                .config_load_report()
                .is_some_and(|report| report.status != ConfigLoadStatus::Missing)
        {
            tracing::warn!("Failed to load config.lisp: {}", e);
            eprintln!("Warning: Failed to load config.lisp: {e:#}");
        }
    }
    // Disable startup mode
    shell.environment.write().startup_mode = false;

    if run_mode.needs_interactive_services() && !cli.no_config {
        shell.reload_mcp_config();
    }

    if interactive_input {
        // Prewarm executable names in the background for command prefix search.
        // The ticket binds both disk and live scan results to the PATH snapshot
        // captured before the worker starts.
        let paths = shell.environment.read().variable_state.paths.clone();
        let activation = crate::completion::generator::activate_system_command_cache(&paths);
        if let Some(names) = crate::environment::load_cached_executables(&paths) {
            let set = names.iter().cloned().collect();
            if crate::completion::generator::publish_cached_system_commands(&activation, set) {
                shell.environment.write().set_executable_names(names);
            }
        }
        shell.environment.read().prewarm_executables();
    }

    let mut ctx = create_context(&shell);

    // Covers all three modes, including `-c`, which a `!` chat can reach.
    let _chat_jobs_shutdown = ChatJobsShutdown;

    match run_mode {
        RunMode::LispInline(script) => execute_lisp(&mut shell, &mut ctx, &script).await,
        RunMode::LispFile { path, .. } => execute_lisp_file(&mut shell, &mut ctx, &path).await,
        RunMode::Command { command, .. } => execute_command(&mut shell, &mut ctx, &command).await,
        RunMode::Interactive | RunMode::Notebook(_) => {
            run_session(&mut shell, &mut ctx, interactive_input).await
        }
    }
}

/// Kills every managed `!` chat command when the shell leaves.
///
/// The registry behind it is a `LazyLock`, which is never dropped, so nothing
/// else runs `AgentJobs`' own `Drop` and the process groups would outlive the
/// shell. `std::process::exit` skips this, which is why the signal watcher in
/// `bootstrap.rs` calls the same function before exiting.
struct ChatJobsShutdown;

impl Drop for ChatJobsShutdown {
    fn drop(&mut self) {
        dsh_builtin::chat_jobs_shutdown();
    }
}

pub fn create_context(shell: &Shell) -> Context {
    // Use safe Context creation (avoid panics)
    Context::new_safe(shell.pid, shell.pgid, true)
}

// Create a function to create context with different settings for non-interactive mode
pub fn create_context_for_command(shell: &Shell) -> Context {
    // For command mode execution, use a minimal context that doesn't require full TTY access
    use dsh_types::terminal::{ShellMode, TerminalState};
    use nix::sys::termios::tcgetattr;
    use nix::unistd::isatty;
    use std::os::unix::io::AsRawFd;

    let stdin_fd = std::io::stdin().as_raw_fd();
    let stdout_fd = std::io::stdout().as_raw_fd();
    let stderr_fd = std::io::stderr().as_raw_fd();

    let stdin_is_tty = isatty(unsafe { BorrowedFd::borrow_raw(stdin_fd) }).unwrap_or(false);
    let stdout_is_tty = isatty(unsafe { BorrowedFd::borrow_raw(stdout_fd) }).unwrap_or(false);

    // Create a basic terminal state based on whether file descriptors are TTYs
    let terminal_state = if stdin_is_tty {
        // If stdin is a TTY, try to get its terminal settings
        match tcgetattr(unsafe { BorrowedFd::borrow_raw(stdin_fd) }) {
            Ok(tmodes) => TerminalState {
                is_terminal: true,
                tmodes: Some(tmodes),
                supports_job_control: true,
            },
            Err(_) => {
                // If we can't get terminal settings from stdin, create a basic one
                // This will be the case in some test environments
                TerminalState {
                    is_terminal: false,
                    tmodes: None,
                    supports_job_control: false,
                }
            }
        }
    } else {
        // Stdin is not a TTY, create a non-terminal state
        TerminalState::non_terminal()
    };

    let shell_mode = if stdin_is_tty && stdout_is_tty {
        ShellMode::Interactive
    } else if stdin_is_tty && !stdout_is_tty {
        ShellMode::Pipeline
    } else {
        ShellMode::Script
    };

    // For command execution in test environments, try to get Termios from any available file descriptor
    // that's a TTY. If none are available, fall back to new_safe which doesn't require TTY.
    let shell_tmode = if let Some(tmodes) = &terminal_state.tmodes {
        tmodes.clone()
    } else {
        // Try to get terminal settings from any standard file descriptor that might be a TTY
        match tcgetattr(unsafe { BorrowedFd::borrow_raw(stdin_fd) })
            .or_else(|_| tcgetattr(unsafe { BorrowedFd::borrow_raw(stdout_fd) }))
            .or_else(|_| tcgetattr(unsafe { BorrowedFd::borrow_raw(stderr_fd) }))
        {
            Ok(tmodes) => tmodes,
            Err(_) => {
                // For environments where no TTY is available (test environments, pipes, etc.),
                // try /dev/tty as a last resort
                use nix::fcntl::{OFlag, open};
                use nix::sys::stat::Mode;

                match open("/dev/tty", OFlag::O_RDONLY, Mode::empty())
                    .ok()
                    .and_then(|tty_fd| tcgetattr(tty_fd).ok())
                {
                    Some(tmodes) => tmodes,
                    None => {
                        // No TTY available at all - use Context::new_safe which handles this
                        debug!("No TTY available for command execution, using safe context");
                        return Context::new_safe(shell.pid, shell.pgid, false);
                    }
                }
            }
        }
    };

    Context {
        shell_pid: shell.pid,
        shell_pgid: shell.pgid,
        shell_tmode: Some(shell_tmode),
        terminal_state: terminal_state.clone(),
        shell_mode,
        foreground: false, // For command execution, not foreground
        interactive: terminal_state.is_terminal,
        infile: stdin_fd,
        outfile: stdout_fd,
        errfile: stderr_fd,
        captured_out: None,
        output_observer: None,
        save_history: true,
        pid: None,
        pgid: None,
        process_count: 0,
    }
}

fn initialize_script_ai(
    shell: &Shell,
    confirmation: Option<std::sync::Arc<dyn crate::ai_features::ConfirmationHandler>>,
) {
    // Initialize AI service for non-interactive commands.
    //
    // The service always exists and follows the shared `ai_client` slot (see
    // `Repl::new`): a key exported mid-script still takes effect, and callers
    // keep asking `ai_configured()` / the slot rather than `is_some()`.
    use std::sync::Arc;

    let env_handle = Arc::clone(&shell.environment);
    let slot = env_handle.read().integration_state.ai_client.clone();
    let shared = crate::ai_features::SharedChatClient::new(slot);
    let mcp_manager = env_handle.read().integration_state.mcp_manager.clone();
    let safety_level = env_handle.read().policy_state.safety_level.clone();
    let policy = crate::ai_features::AgentPolicyHandles {
        safety_level,
        safety_guard: shell.safety_guard.clone(),
        execute_allowlist: env_handle.read().policy_state.execute_allowlist.clone(),
        agent_session_allowlist: env_handle
            .read()
            .policy_state
            .agent_session_allowlist
            .clone(),
    };
    let response_language = env_handle
        .read()
        .integration_state
        .response_language
        .clone();
    let chat_model = env_handle.read().integration_state.chat_model.clone();
    let service = Arc::new(crate::ai_features::LiveAiService::new(
        shared,
        mcp_manager,
        policy,
        confirmation,
        response_language,
        chat_model,
    ));
    shell.environment.write().integration_state.ai_service = Some(service);
}

pub async fn execute_command(shell: &mut Shell, _ctx: &mut Context, command: &str) -> ExitCode {
    debug!("start shell");
    shell.set_signals();

    initialize_script_ai(shell, None);

    // For command execution, we create a special context that doesn't require full TTY access
    // This avoids the /dev/tty access issue in test environments
    let mut ctx = create_context_for_command(shell);

    // In command mode, we may not have interactive features available
    // Set appropriate context flags for non-interactive execution
    ctx.interactive = false;

    let cwd = crate::history::current_cwd();
    let evaluated = shell.eval_str(&mut ctx, command.to_string(), false).await;
    let status = match evaluated {
        Ok(code) => {
            shell.record_history_outcome_at(command, code, std::time::Duration::ZERO, None, cwd);
            debug!("run command mode {:?} : {:?}", command, &code);
            ExitCode::from(code.clamp(0, 255) as u8)
        }
        Err(err) => {
            display_user_error(&err, true);
            ExitCode::FAILURE
        }
    };
    finish_noninteractive(shell, status)
}

fn finish_noninteractive(shell: &mut Shell, status: ExitCode) -> ExitCode {
    // Normal execution-environment exit: release `Active` known-async
    // ownership so background helpers outlive this process instead of being
    // waited on (the old exit drain) or killed (`Drop` safety cleanup).
    // Detach runs for `Ok` and `Err` alike: an already-launched helper is
    // not un-launched by a later foreground failure. A validation failure
    // keeps ownership (the `Drop` cleanup still kills) and reports an
    // infrastructure failure rather than orphaning live state.
    // `>(...)` consumers are likewise released without signal/wait so tail
    // bytes survive `dogesh -c 'produce > >(consumer)'`; `<(...)` producers
    // stay owned for `Drop` cleanup.
    if let Err(err) = shell.detach_known_async_jobs_for_normal_exit() {
        display_user_error(
            &anyhow::anyhow!("failed to detach background jobs for normal exit: {err:#}"),
            true,
        );
        return ExitCode::FAILURE;
    }
    let _ = shell.detach_process_substitution_consumers_for_normal_exit();
    status
}

pub async fn execute_lisp(shell: &mut Shell, _ctx: &mut Context, lisp_script: &str) -> ExitCode {
    debug!("Executing Lisp program: {}", lisp_script);
    shell.set_signals();

    // Program argv is bound after config.lisp so script invocation is the
    // final authority; for `-l` this exposes `*argv0*` = "dogesh".
    shell.lisp_engine.borrow().sync_program_invocation();
    match shell.lisp_engine.borrow().run_program(lisp_script) {
        Ok(value) => {
            debug!("Lisp program executed successfully: {:?}", value);
            // Print the result if it's not NIL
            if value != Value::NIL
                && let Err(err) = writeln!(std::io::stdout(), "{value}")
            {
                eprintln!("Error writing to stdout: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Error executing Lisp script: {err:#}");
            ExitCode::FAILURE
        }
    }
}

/// Execute a Lisp script file as a program.
///
/// Output contract matches [`execute_lisp`]: the final value prints unless
/// NIL, success exits 0, and any read/parse/runtime failure exits 1 with
/// the script path in the diagnostic. A non-NIL result never becomes the
/// process exit status.
pub async fn execute_lisp_file(shell: &mut Shell, _ctx: &mut Context, path: &Path) -> ExitCode {
    debug!("Executing Lisp script file: {}", path.display());
    shell.set_signals();

    shell.lisp_engine.borrow().sync_program_invocation();
    match shell.lisp_engine.borrow().run_program_file(path) {
        Ok(value) => {
            debug!("Lisp script file executed successfully: {:?}", value);
            if value != Value::NIL
                && let Err(err) = writeln!(std::io::stdout(), "{value}")
            {
                eprintln!("Error writing to stdout: {err}");
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Error executing Lisp script: {err:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn run_interactive(shell: &mut Shell, ctx: &mut Context) -> ExitCode {
    run_session(shell, ctx, isatty(io::stdin().as_fd()).unwrap_or(false)).await
}

async fn run_session(shell: &mut Shell, ctx: &mut Context, interactive_input: bool) -> ExitCode {
    debug!("start shell");
    shell.set_signals();
    ctx.save_history = false;

    // Herdr lifecycle reporting, if this process is running inside a Herdr
    // pane and `DOGESH_HERDR_ENABLED` is set (default off). Scoped to this
    // function (not `Repl::new`/`Drop for Repl`, which runs across unrelated
    // unit tests) and to interactive/notebook mode only - a one-shot `-c`/`-l`
    // invocation isn't the "pane a human is watching" model Herdr targets.
    // `_lifecycle_shutdown` releases authority on every return path out of
    // this function.
    let (lifecycle, owner_marker) = {
        let env = shell.environment.read();
        agent_lifecycle::activate(&env)
    };
    shell.environment.write().integration_state.lifecycle = lifecycle.clone();
    if let Some((key, value)) = owner_marker {
        // Published through the shell's own environment as an exported
        // variable, not only `std::env::set_var`: `dsh/src/process/process.rs`
        // builds each spawned child's `envp` explicitly from the exported
        // shell variables, so a nested `dsh` (or any other agent CLI started
        // from inside this shell) only sees this marker if it goes through
        // that path. The agent lifecycle code intentionally also sets the
        // real process environment marker for plain `Command::new` children.
        shell
            .environment
            .write()
            .set_and_export_shell_var(key.to_string(), value);
        spawn_herdr_shutdown_signal_watcher(lifecycle.clone());
    }
    let _lifecycle_shutdown = agent_lifecycle::ShutdownGuard::new(lifecycle);

    // Scripts share session setup and exit semantics, but have no editor
    // or prompt. Keep their existing confirmation policy and chpwd hooks.
    if !interactive_input {
        initialize_script_ai(
            shell,
            Some(crate::repl::confirmation::ReplConfirmationHandler::new()),
        );
        let status = run_piped(shell, ctx).await;
        shell.save_directory_history();
        return status;
    }

    let mut repl = Repl::new(shell);
    if let Err(err) = repl.shell.eval_str(ctx, "cd .".to_string(), false).await {
        display_user_error(&err, true);
        return ExitCode::FAILURE;
    }

    // Interactive mode
    debug!("Running in interactive mode");
    let status = match repl.run_interactive().await {
        // `exit [N]` ends the session with its status; other normal
        // endings (Ctrl+D, Ctrl+C twice) keep reporting success.
        Ok(()) if repl.shell.exited.is_some() => last_status_exit_code(repl.shell),
        Ok(()) => ExitCode::from(0),
        Err(err) if err.is::<crate::ShellExit>() => ExitCode::SUCCESS,
        Err(err) => {
            display_user_error(&err, true);
            return ExitCode::FAILURE;
        }
    };
    repl.shell
        .detach_process_substitution_consumers_for_normal_exit();
    status
}

async fn run_piped(shell: &mut Shell, ctx: &mut Context) -> ExitCode {
    if let Err(err) = shell.eval_str(ctx, "cd .".to_string(), false).await {
        display_user_error(&err, true);
        return ExitCode::FAILURE;
    }
    // Pipe mode - read from stdin
    debug!("Running in pipe mode");
    // Children and builtins share fd 0. Bypass Stdin's process-wide buffer.
    let fd = match io::stdin().as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(error) => {
            eprintln!("Error reading input: {error}");
            return ExitCode::FAILURE;
        }
    };
    let reader = script_reader(File::from(fd));
    // Lines of a command that is not complete yet (trailing `&&`/`|`,
    // open quote, ...). Running each physical line alone would let
    // `false &&` fail as a syntax error and then run the next line
    // unconditionally.
    let mut pending = ScriptInput::default();
    let mut reader = reader;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                // Trim only at the start of a command. Leading and trailing
                // spaces on subsequent lines can be part of a quoted word.
                let line = if pending.remainder().is_empty() {
                    line.trim_start_matches(SHELL_WHITESPACE)
                } else {
                    &line
                };
                if line.is_empty() {
                    continue;
                }
                if let Some(input) = pending.push_line(line)
                    && !input.is_empty()
                    && run_piped_command(shell, ctx, input).await
                {
                    return finish_noninteractive(shell, last_status_exit_code(shell));
                }
            }
            Err(err) => {
                eprintln!("Error reading input: {err}");
                return ExitCode::FAILURE;
            }
        }
    }
    // Input ended mid-command: run it anyway so the syntax error is
    // reported, as `sh` reports an unexpected end of file.
    if !pending.remainder().is_empty() {
        run_piped_command(shell, ctx, pending.remainder()).await;
    }
    // End of input: like `sh < script`, the status of the last command.
    finish_noninteractive(shell, last_status_exit_code(shell))
}

fn script_reader(mut file: File) -> Box<dyn BufRead> {
    if file.metadata().is_ok_and(|meta| meta.is_file()) && file.stream_position().is_ok() {
        Box::new(BufReader::new(ScriptFile(file)))
    } else {
        // A pipe cannot return bytes to the next reader.
        Box::new(BufReader::with_capacity(1, file))
    }
}

/// Return at most one physical line per read, rewinding any bytes past it on
/// the shared file description before the shell passes fd 0 to a command.
struct ScriptFile(File);

impl Read for ScriptFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.0.read(buf)?;
        if let Some(newline) = buf[..count].iter().position(|&byte| byte == b'\n') {
            let end = newline + 1;
            if end < count {
                self.0.seek_relative(-((count - end) as i64))?;
            }
            return Ok(end);
        }
        Ok(count)
    }
}

/// Stop reading on explicit exit, an open control header or a fatal batch error. The
/// evaluator has already published the status in either case.
async fn run_piped_command(shell: &mut Shell, ctx: &mut Context, input: &str) -> bool {
    debug!("Processing pipe input: {}", input);
    if let Err(err) = shell.eval_str(ctx, input.to_string(), false).await {
        eprint!("Error executing '{input}': ");
        display_user_error(&err, true);
        if err.is::<crate::shell::BatchInputError>() {
            return true;
        }
    }
    shell.exited.is_some()
}

fn last_status_exit_code(shell: &Shell) -> ExitCode {
    let status = shell.environment.read().last_exit_status;
    ExitCode::from(status.clamp(0, 255) as u8)
}

// Publish the prepared baseline under one lock before reload can apply.
pub(crate) fn publish_command_history(
    shared: &std::sync::Arc<parking_lot::Mutex<crate::history::History>>,
    loaded: crate::history::History,
) {
    shared.lock().install_startup_history(loaded);
}

/// Read the bounded baseline in one SQLite snapshot, outside the shared lock.
pub(crate) fn prepare_command_history(history: &mut crate::history::History) {
    if let Err(error) = history.load() {
        tracing::warn!("Failed to load command history: {error}");
    }
    history.start_background_writer();
}

// Terminal initialization failure has no retry owner.
pub(crate) fn fail_command_history_initialization(
    shared: &std::sync::Arc<parking_lot::Mutex<crate::history::History>>,
) {
    shared.lock().end_startup_initialization();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_terminal_sessions_use_interactive_workers() {
        for (args, session) in [
            (vec!["dogesh"], true),
            (vec!["dogesh", "--notebook", "book"], true),
            (vec!["dogesh", "-c", "echo ok"], false),
            (vec!["dogesh", "-l", "(+ 1 2)"], false),
            (vec!["dogesh", "lisp", "program.lisp"], false),
            (vec!["dogesh", "completion", "example"], false),
            (vec!["dogesh", "import", "fish"], false),
            (vec!["dogesh", "--__dsh-internal-exec-fd", "9"], false),
        ] {
            for tty in [false, true] {
                let cli = Cli::try_parse_from(&args).unwrap();
                assert_eq!(
                    Invocation::new(cli, tty).interactive_input,
                    session && tty,
                    "{args:?} tty={tty}"
                );
            }
        }
    }
}
