//! Submit the interactive command, track its outcome, and handle interrupt and EOF.
use super::super::handler::get_tmode_safe;
use crate::command_timing;
use crate::errors::display_user_error;
use crate::lisp::{Value, prompt_form};
use crate::repl::Repl;
use crate::repl::render_transient_prompt_to;
use crate::terminal::renderer::{TerminalRenderer, flush_stdout_bytes};
use anyhow::Result;
use crossterm::queue;
use crossterm::style::Print;
use dsh_types::Context;
use dsh_types::command_block::{AiWatchSummary, CommandBlock};
use dsh_types::observed_output::{ObservedOutput, ObservedOutputSnapshot};
use dsh_types::output_history::OutputEntry;
use std::time::{Instant, SystemTime};
use tracing::{debug, warn};

const COMMAND_BLOCK_MAX_OBSERVED_BYTES: usize = 1024 * 1024;

fn write_terminal_control(bytes: &[u8]) {
    if let Err(err) = flush_stdout_bytes(bytes) {
        warn!("Failed to write terminal control sequence: {}", err);
    }
}

fn write_command_boundary(bytes: &[u8]) {
    if let Err(err) = flush_stdout_bytes(bytes) {
        warn!("Failed to write command boundary: {}", err);
    }
}

fn needs_continuation(input: &str, foreground: bool) -> bool {
    if crate::ai_task_input::classify(input).is_some() {
        return false;
    }
    // Only foreground Enter interprets |! as a literal question.
    let command = if foreground && input.contains("|!") {
        crate::ai_task_input::output_pipe(input).map_or(input, |(left, _)| left)
    } else {
        input
    };
    crate::parser::is_incomplete_input(command)
}

/// Collect another physical line, or promote the complete logical command for submission.
fn continue_incomplete_input(repl: &mut Repl<'_>, foreground: bool) -> bool {
    let line = repl.input.as_str();
    let command = repl.state.logical_input(line);
    if needs_continuation(&command, foreground) {
        repl.state.multiline_buffer.push_str(line);
        repl.state.multiline_buffer.push('\n');
        repl.input.clear();
        repl.completion_ui.completion.clear();
        repl.ai_ui.suggestion_manager.clear();

        write_command_boundary(b"\r\n");
        let mut renderer = TerminalRenderer::new();
        repl.print_prompt(&mut renderer);
        renderer.flush().ok();
        return true;
    }
    promote_continuation(repl);
    false
}

fn promote_continuation(repl: &mut Repl<'_>) {
    if !repl.state.multiline_buffer.is_empty() {
        repl.input
            .prepend_continuation(&repl.state.multiline_buffer);
        repl.state.multiline_buffer.clear();
    }
}

/// Execute the current content of the input buffer.
pub(crate) async fn handle_execute(repl: &mut Repl<'_>) -> Result<()> {
    debug!(
        "ENTER_KEY_HANDLER: Starting Enter key processing, input='{}'",
        repl.input.as_str()
    );

    // A Lisp quote or a literal |! must reach the reader before any shell
    // continuation, abbreviation or AI shortcut can interpret it.
    let form = prompt_form(&repl.state.logical_input(repl.input.as_str()));
    if form.is_some() {
        promote_continuation(repl);
    } else if continue_incomplete_input(repl, true) {
        return Ok(());
    }

    let literal_input =
        form.is_some() || crate::ai_task_input::classify(repl.input.as_str()).is_some();

    // AI Output Pipe (|!)
    if !literal_input && let Some((command, query)) = repl.detect_ai_pipe() {
        repl.input.clear();
        repl.run_ai_pipe(command, query).await?;
        return Ok(());
    }

    let ai_watch_request = if literal_input {
        None
    } else {
        match crate::repl::ai_watch::parse_ai_watch(repl.input.as_str()) {
            Ok(request) => request,
            Err(err) => {
                let mut renderer = TerminalRenderer::new();
                queue!(renderer, Print(format!("\r\nai-watch: {err}\r\n"))).ok();
                repl.print_prompt(&mut renderer);
                repl.print_input(&mut renderer, true, true);
                renderer.flush().ok();
                return Ok(());
            }
        }
    };

    if ai_watch_request.is_some() && repl.ai_service().is_none() {
        let mut renderer = TerminalRenderer::new();
        queue!(
            renderer,
            Print(format!(
                "\r\nai-watch: AI service is not configured. {}\r\n",
                dsh_openai::API_KEY_SETUP_HINT
            ))
        )
        .ok();
        repl.print_prompt(&mut renderer);
        repl.print_input(&mut renderer, true, true);
        renderer.flush().ok();
        return Ok(());
    }

    if !literal_input && ai_watch_request.is_none() {
        super::super::abbreviation::expand(repl, "");
    }

    repl.input.completion.take();
    repl.stop_history_mode();

    // Transient Prompt Logic
    if repl
        .shell
        .environment
        .read()
        .completion_state
        .input_preferences
        .transient_prompt
    {
        let mut stdout = std::io::stdout();
        let prompt_width = repl.terminal_ui.prompt_mark_width;
        let cols = repl.terminal_ui.columns;

        render_transient_prompt_to(&mut stdout, &repl.input, prompt_width, cols as u16).ok();
    }

    write_command_boundary(b"\r\n");
    if !repl.input.is_empty() {
        let original_input = repl.input.to_string();
        let input_str = ai_watch_request
            .as_ref()
            .map(|request| request.command.clone())
            .unwrap_or_else(|| original_input.clone());

        execute_shell_command(repl, input_str, ai_watch_request, form).await?;

        while let Some(command) = repl.shell.pop_requested_eval_command() {
            // Queued by `blocks rerun` and by the block browser's `r`.
            write_command_boundary(format!("\r\nblocks run: {command}\r\n").as_bytes());
            let _drain_guard = repl.shell.begin_pending_eval_drain()?;
            let form = prompt_form(&command);
            execute_shell_command(repl, command, None, form).await?;
        }
    }

    if repl.terminal_ui.prompt.read().has_git_root() {
        repl.terminal_ui.prompt.read().trigger_git_check();
    }

    if crate::terminal::terminal_control_enabled()
        && let Ok((columns, rows)) = crossterm::terminal::size()
    {
        // Foreground editors (including Lisp) and menus can consume Resize
        // while the EventStream is paused. Resync before drawing the prompt
        // and re-arming the status line, even when invoked through an alias.
        repl.terminal_ui.columns = columns as usize;
        repl.terminal_ui.lines = rows as usize;
        repl.terminal_ui
            .status_line
            .borrow_mut()
            .set_size(columns, rows);
    }

    // Consume only after queued commands finish. A later cd invalidates the draft.
    let draft = repl
        .shell
        .resume_draft
        .take()
        .filter(|target| target.is_current());
    let mut renderer = TerminalRenderer::new();
    repl.print_prompt(&mut renderer);
    if let Some(target) = draft {
        repl.replace_logical_input(target.command);
        repl.print_input(&mut renderer, true, false);
    }
    renderer.flush().ok();
    Ok(())
}

async fn execute_shell_command(
    repl: &mut Repl<'_>,
    input_str: String,
    ai_watch_request: Option<crate::repl::ai_watch::AiWatchRequest>,
    form: Option<Value>,
) -> Result<()> {
    let start_time = Instant::now();
    let command_timestamp = SystemTime::now();
    repl.state.last_command_string = input_str.clone();
    repl.completion_ui.completion.clear();
    let output_start_id = repl
        .shell
        .environment
        .read()
        .session_output_state
        .output_history
        .latest_id();
    let cwd = std::env::current_dir().ok();
    let worktree = cwd
        .as_deref()
        .and_then(crate::git_context::worktree_identity);
    let cwd = cwd.map(|path| path.to_string_lossy().into_owned());
    let shell_tmode = match get_tmode_safe(&repl.terminal_ui.tmode) {
        Ok(tmode) => tmode,
        Err(e) => {
            warn!("Cannot get terminal mode: {}", e);
            display_user_error(
                &anyhow::anyhow!("terminal initialization error: {}", e),
                false,
            );

            // Command failed to start due to terminal init error
            write_terminal_control(&super::super::shell_integration::command_finished(1));

            // Show new prompt and skip command execution
            let mut renderer = TerminalRenderer::new();
            repl.print_prompt(&mut renderer);
            renderer.flush().ok();
            return Ok(());
        }
    };
    let mut ctx = Context::new(repl.shell.pid, repl.shell.pgid, Some(shell_tmode), true);
    let is_command = crate::history::is_command_history_input(&input_str);
    let output_observer =
        is_command.then(|| ObservedOutput::shared(COMMAND_BLOCK_MAX_OBSERVED_BYTES));
    ctx.output_observer = output_observer.clone();

    write_terminal_control(&super::super::shell_integration::command_output_start(
        &input_str,
    ));

    let result = match &form {
        Some(form) => crate::repl::lisp::execute_form(repl.shell, &ctx, &input_str, form),
        None => {
            repl.shell
                .eval_str(&mut ctx, input_str.clone(), false)
                .await
        }
    };
    let exit_code = match result {
        Ok(code) => {
            debug!("exit: {} : {:?}", input_str, code);
            repl.state.last_status = code;
            code
        }
        Err(err) => {
            display_user_error(&err, false);
            repl.state.last_status = 1;
            1
        }
    };

    write_terminal_control(&super::super::shell_integration::command_finished(
        exit_code,
    ));

    let elapsed = start_time.elapsed();
    if is_command {
        if let Some(cmd_name) = command_timing::extract_command_name(&input_str) {
            {
                let mut timing = repl.services.command_timing.write();
                timing.record(&cmd_name, exit_code, elapsed);
            }
            repl.schedule_command_timing_save();
        }

        let output_entries = repl
            .shell
            .environment
            .read()
            .session_output_state
            .output_history
            .entries_after_id(output_start_id);
        let observed_output = output_observer.as_ref().and_then(snapshot_observed_output);
        let watched_output = observed_output
            .as_ref()
            .filter(|output| !output.is_empty())
            .map(combined_observed_output)
            .unwrap_or_else(|| combined_output(&output_entries));

        repl.shell.record_history_outcome_at(
            &input_str,
            exit_code,
            elapsed,
            Some(&watched_output),
            cwd.clone(),
        );

        let watch_summary = if let Some(request) = ai_watch_request.as_ref() {
            summarize_ai_watch(
                repl,
                request,
                &input_str,
                &watched_output,
                exit_code,
                elapsed,
            )
            .await
        } else {
            None
        };

        let mut block = CommandBlock::new(
            input_str.clone(),
            cwd,
            exit_code,
            elapsed.as_millis() as u64,
            &output_entries,
            watch_summary,
        );
        if let Some(output) = observed_output.as_ref()
            && !output.is_empty()
        {
            apply_observed_output_to_block(&mut block, output);
        }
        block.is_lisp = form.is_some();
        block.timestamp = command_timestamp;
        block.worktree = worktree;
        repl.shell
            .environment
            .write()
            .session_output_state
            .command_blocks
            .push(block);
    }

    // Auto-Notify logic
    {
        let prefs = repl
            .shell
            .environment
            .read()
            .completion_state
            .input_preferences;
        crate::repl::notify::notify_command_finished(&prefs, &input_str, elapsed, exit_code);
    }

    repl.input.clear();
    repl.ai_ui.suggestion_manager.clear();
    repl.state.last_command_time = Some(Instant::now());
    repl.state.last_duration = Some(elapsed);

    // The diagnosis hint for failed commands is rendered as a transient
    // annotation next to the prompt (see `failure_hint`), not printed here:
    // a plain print would stay in the scrollback.

    Ok(())
}

async fn summarize_ai_watch(
    repl: &mut Repl<'_>,
    request: &crate::repl::ai_watch::AiWatchRequest,
    command: &str,
    output: &str,
    exit_code: i32,
    elapsed: std::time::Duration,
) -> Option<AiWatchSummary> {
    let service = repl.ai_service()?;
    let status = if exit_code == 0 {
        "completed"
    } else {
        "failed"
    }
    .to_string();

    let mut renderer = TerminalRenderer::new();
    queue!(renderer, Print("\r\n")).ok();
    renderer.flush().ok();

    // The command has already run; this is the summary afterwards, and it is
    // the only thing between the user and their prompt. Waiting for it on the
    // REPL's own task is what made a slow provider look like a hung shell.
    let summary = crate::ai_features::await_with_progress(
        "ai-watch: analyzing command output...",
        service.as_ref(),
        crate::ai_features::summarize_watch(
            service.as_ref(),
            command,
            request.goal.as_deref(),
            output,
            exit_code,
            elapsed.as_millis() as u64,
        ),
    )
    .await;

    let Some(summary) = summary else {
        queue!(renderer, Print("ai-watch: analysis cancelled\r\n")).ok();
        renderer.flush().ok();
        return Some(AiWatchSummary {
            goal: request.goal.clone(),
            status: "analysis-cancelled".to_string(),
            notes: vec!["analysis cancelled".to_string()],
            suggested_commands: Vec::new(),
            raw_response: None,
        });
    };

    match summary {
        Ok(response) => {
            queue!(renderer, Print(format!("ai-watch:\r\n{}\r\n", response))).ok();
            renderer.flush().ok();
            Some(AiWatchSummary::new(request.goal.clone(), status, response))
        }
        Err(err) => {
            let message = format!("analysis failed: {err}");
            queue!(renderer, Print(format!("ai-watch: {message}\r\n"))).ok();
            renderer.flush().ok();
            Some(AiWatchSummary {
                goal: request.goal.clone(),
                status: "analysis-failed".to_string(),
                notes: vec![message],
                suggested_commands: Vec::new(),
                raw_response: None,
            })
        }
    }
}

fn combined_output(entries: &[OutputEntry]) -> String {
    if entries.is_empty() {
        return "(no output captured)".to_string();
    }

    entries
        .iter()
        .map(|entry| {
            let mut text = String::new();
            if !entry.stdout.is_empty() {
                text.push_str(&entry.stdout);
            }
            if !entry.stderr.is_empty() {
                if !text.is_empty() {
                    text.push_str("\n--- STDERR ---\n");
                }
                text.push_str(&entry.stderr);
            }
            text
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn snapshot_observed_output(
    observer: &dsh_types::observed_output::SharedOutputObserver,
) -> Option<ObservedOutputSnapshot> {
    observer.lock().ok().map(|observer| observer.snapshot())
}

fn combined_observed_output(output: &ObservedOutputSnapshot) -> String {
    let mut text = String::new();
    if !output.stdout.is_empty() {
        text.push_str(&console::strip_ansi_codes(&output.stdout));
    }
    if !output.stderr.is_empty() {
        if !text.is_empty() {
            text.push_str("\n--- STDERR ---\n");
        }
        text.push_str(&console::strip_ansi_codes(&output.stderr));
    }
    if text.is_empty() {
        "(no output captured)".to_string()
    } else {
        text
    }
}

fn apply_observed_output_to_block(block: &mut CommandBlock, output: &ObservedOutputSnapshot) {
    block.stdout = console::strip_ansi_codes(&output.stdout).to_string();
    block.stderr = console::strip_ansi_codes(&output.stderr).to_string();
}

/// Execute the current content of the input buffer in the background.
pub(crate) async fn handle_execute_background(repl: &mut Repl<'_>) -> Result<()> {
    if continue_incomplete_input(repl, false) {
        return Ok(());
    }
    super::super::abbreviation::expand(repl, "");
    repl.input.completion.take();
    repl.stop_history_mode();
    print!("\r\n");
    if !repl.input.is_empty() {
        let start_time = Instant::now();
        repl.completion_ui.completion.clear();
        let input = repl.input.to_string();
        repl.state.last_command_string = input.clone();
        let shell_tmode = match get_tmode_safe(&repl.terminal_ui.tmode) {
            Ok(tmode) => tmode,
            Err(e) => {
                warn!("Cannot get terminal mode for background execution: {}", e);
                display_user_error(
                    &anyhow::anyhow!("terminal initialization error: {}", e),
                    false,
                );

                // Command failed to start due to terminal init error
                write_terminal_control(&super::super::shell_integration::command_finished(1));

                let mut renderer = TerminalRenderer::new();
                repl.print_prompt(&mut renderer);
                renderer.flush().ok();
                return Ok(());
            }
        };
        let mut ctx = Context::new(repl.shell.pid, repl.shell.pgid, Some(shell_tmode), true);

        write_terminal_control(&super::super::shell_integration::command_output_start(
            &input,
        ));

        let cwd = crate::history::current_cwd();
        let exit_code = match repl.shell.eval_str(&mut ctx, input.clone(), true).await {
            Ok(code) => {
                repl.state.last_status = code;
                code
            }
            Err(err) => {
                display_user_error(&err, false);
                repl.state.last_status = 1;
                1
            }
        };

        write_terminal_control(&super::super::shell_integration::command_finished(
            exit_code,
        ));

        repl.input.clear();
        repl.ai_ui.suggestion_manager.clear();
        let elapsed = start_time.elapsed();
        repl.shell
            .record_history_outcome_at(&input, exit_code, elapsed, None, cwd);
        repl.state.last_duration = Some(elapsed);
    }

    if repl.terminal_ui.prompt.read().has_git_root() {
        repl.terminal_ui.prompt.read().trigger_git_check();
    }

    // After command execution, show new prompt
    let mut renderer = TerminalRenderer::new();
    repl.print_prompt(&mut renderer);
    renderer.flush().ok();
    Ok(())
}

/// Handle Ctrl+C interrupt.
/// Ctrl-D on an empty line: end of input.
///
/// Sets `should_exit`; the REPL loop's stopped-job check then produces the
/// bash-like "There are stopped jobs." retry behavior.
pub(crate) fn handle_eof(repl: &mut Repl<'_>) -> Result<()> {
    let mut renderer = TerminalRenderer::new();
    queue!(renderer, Print("\r\nexit\r\n")).ok();
    renderer.flush().ok();
    repl.state.should_exit = true;
    Ok(())
}

/// Ctrl-Z on an empty line: resume the most recently stopped job.
///
/// Delegates to the `fg` builtin rather than reimplementing tcsetpgrp/SIGCONT.
pub(crate) fn handle_resume_last_job(repl: &mut Repl<'_>) -> Result<()> {
    // Named key bindings can invoke this action without the default key guard.
    if !repl.input.is_empty() || !repl.state.multiline_buffer.is_empty() {
        return Ok(());
    }
    let Some(job_id) = repl
        .shell
        .wait_jobs
        .iter()
        .rev()
        .find(|job| job.is_fully_stopped())
        .map(|job| job.job_id)
    else {
        return Ok(());
    };

    let shell_tmode = match get_tmode_safe(&repl.terminal_ui.tmode) {
        Ok(tmode) => tmode,
        Err(e) => {
            warn!("Cannot get terminal mode for resume: {}", e);
            return Ok(());
        }
    };
    let ctx = Context::new(repl.shell.pid, repl.shell.pgid, Some(shell_tmode), true);

    crossterm::terminal::disable_raw_mode().ok();
    let result = crate::proxy::resume_job_foreground(repl.shell, &ctx, job_id);
    crossterm::terminal::enable_raw_mode().ok();

    if let Err(e) = result {
        warn!("Failed to resume job {}: {}", job_id, e);
    }

    repl.input.clear();
    let mut renderer = TerminalRenderer::new();
    repl.print_prompt(&mut renderer);
    repl.print_input(&mut renderer, true, false);
    renderer.flush().ok();
    Ok(())
}

pub(crate) fn handle_interrupt(repl: &mut Repl<'_>) -> Result<()> {
    if let Some(service) = &repl.shell.environment.read().integration_state.ai_service {
        service.cancel_requests();
    }
    debug!("CTRL_C_HANDLER: Ctrl+C pressed, processing...");
    let mut renderer = TerminalRenderer::new();

    let should_exit = if cfg!(debug_assertions) {
        repl.terminal_ui.ctrl_c_state.on_pressed()
    } else {
        false
    };

    if should_exit {
        queue!(renderer, Print("\r\nExiting shell...\r\n")).ok();
        renderer.flush().ok();
        repl.state.should_exit = true;
        Ok(())
    } else {
        if cfg!(debug_assertions) {
            queue!(
                renderer,
                Print("\r\n(Press Ctrl+C again within 3 seconds to exit)\r\n")
            )
            .ok();
        } else {
            queue!(renderer, Print("\r\n")).ok();
        }

        // OSC 133 D: Command finished (interrupted)
        // 130 is the standard exit code for SIGINT
        write_terminal_control(&super::super::shell_integration::command_finished(130));

        repl.input.clear();
        repl.state.multiline_buffer.clear();
        repl.ai_ui.suggestion_manager.clear();
        repl.stop_history_mode();
        repl.print_prompt(&mut renderer);
        renderer.flush().ok();
        Ok(())
    }
}

#[test]
fn ai_pipe_question_is_literal_for_continuation() {
    assert!(!needs_continuation("echo ok |! what's this", true));
    assert!(needs_continuation("echo 'open |! question", true));
    assert!(needs_continuation("echo ok |! what's this", false));
}
