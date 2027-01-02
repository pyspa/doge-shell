//! The interactive event loop: `run_interactive`'s select loop and every `LoopEvent` handler it dispatches to (background tick, AI refresh, git refresh, scheduler, completion refresh, terminal input).
use super::*;

impl<'a> Repl<'a> {
    pub async fn run_interactive(&mut self) -> Result<()> {
        self.setup();
        self.start_cron_runner(&dsh_builtin::config_paths::cron_state_dir());

        debug!(
            "shell setpgid pid:{:?} pgid:{:?}",
            self.shell.pid, self.shell.pgid
        );
        let _ = tcsetpgrp(
            unsafe { BorrowedFd::borrow_raw(SHELL_TERMINAL) },
            self.shell.pgid,
        )
        .context("failed tcsetpgrp");
        self.terminal_ui.tmode = match tcgetattr(unsafe { BorrowedFd::borrow_raw(SHELL_TERMINAL) })
        {
            Ok(tmode) => Some(tmode),
            Err(e) => {
                warn!("Failed to get terminal attributes: {}", e);
                None
            }
        };
        {
            let mut renderer = TerminalRenderer::new();
            self.print_prompt(&mut renderer);
            renderer.flush().ok();
        }
        self.shell.check_job_state().await?;
        self.event_loop.resume_input();

        loop {
            let event = self.event_loop.next_event().await;
            if !self.handle_loop_event(event).await? {
                break;
            }

            if self.completion_ui.start_completion {
                self.completion_ui.start_completion = false;
            }
            if self.should_exit_event_loop() {
                break;
            }
        }

        self.event_loop.pause_input();
        self.shell.kill_wait_jobs()?;
        Ok(())
    }

    fn start_cron_runner(&mut self, state_dir: &std::path::Path) {
        // A caller can resume the same REPL after cancelling the event loop.
        // Keep its original driver owned until Repl::drop aborts it.
        if self.background_tasks.cron_task.is_some() {
            return;
        }
        match crate::cron::store::SqliteCronStore::open(state_dir) {
            Ok(store) => {
                self.background_tasks.cron_task =
                    Some(tokio::spawn(crate::cron::runner::cron_runner_task(
                        Arc::new(store),
                        self.shell.environment.read().cron_health.clone(),
                    )));
            }
            Err(error) => warn!("cron: session driver disabled, could not open its store: {error}"),
        }
    }

    async fn handle_loop_event(&mut self, event: event_loop::LoopEvent) -> Result<bool> {
        match event {
            event_loop::LoopEvent::BackgroundTick => self.handle_background_tick().await?,
            event_loop::LoopEvent::AiRefreshTick => self.handle_ai_refresh_tick(),
            event_loop::LoopEvent::ExplanationRefreshTick => {
                if self.ai_ui.explanation_dirty {
                    self.ai_ui.explanation_dirty = false;
                    self.refresh_argument_explanation();
                }
            }
            event_loop::LoopEvent::ExplanationIdle => self.handle_explanation_idle(),
            event_loop::LoopEvent::GitRefresh => self.handle_git_refresh_request(),
            event_loop::LoopEvent::CompletionRefresh => self.handle_completion_refresh(),
            event_loop::LoopEvent::Ai(event) => self.handle_ai_event(event),
            event_loop::LoopEvent::BackgroundIo(event) => self.handle_background_io_event(event),
            event_loop::LoopEvent::TerminalInput(event) => {
                return self.handle_terminal_input(event).await;
            }
            event_loop::LoopEvent::TerminalError(error) => return Err(error.into()),
            event_loop::LoopEvent::TerminalClosed => return Ok(false),
        }
        Ok(true)
    }

    fn handle_ai_refresh_tick(&mut self) {
        let mut need_redraw = false;
        if self.ai_ui.input_preferences.ai_backfill
            && self.input.completion.is_none()
            && self.refresh_inline_suggestion(true)
        {
            need_redraw = true;
        }

        if self.inline_ai_pending() != self.ai_ui.ai_pending_shown {
            need_redraw = true;
        }

        if need_redraw {
            let mut renderer = TerminalRenderer::new();
            self.print_input(&mut renderer, false, false);
            renderer.flush().ok();
        }
    }

    fn handle_explanation_idle(&mut self) {
        if self.ai_ui.input_preferences.ai_explanation
            && self.restored_input_revision != Some(self.input.edit_revision())
            && self.ai_service().is_some()
            && !self.input.is_empty()
            && super::completion::automatic_shell_region(
                &self.state.logical_input(self.input.as_str()),
            )
            && self.ai_ui.pending_ai_explanation_input.as_deref() != Some(self.input.as_str())
            && self.ai_ui.current_ai_explanation.is_none()
        {
            let input = self.input.as_str().to_string();
            self.ai_ui.pending_ai_explanation_input = Some(input.clone());
            let ai_tx = self.ai_ui.ai_tx.clone();
            let service = self.ai_service();

            tokio::spawn(async move {
                if let Some(service) = service {
                    match crate::ai_features::explain_command_inline(service.as_ref(), &input).await
                    {
                        Ok(explanation) => {
                            let _ = ai_tx.send(AiEvent::CommandExplanation {
                                input: input.clone(),
                                explanation,
                            });
                        }
                        Err(error) => {
                            tracing::debug!("Failed to get AI explanation: {}", error);
                            let _ = ai_tx.send(AiEvent::CommandExplanationError {
                                input: input.clone(),
                            });
                        }
                    }
                } else {
                    let _ = ai_tx.send(AiEvent::CommandExplanationError { input });
                }
            });
        }

        self.event_loop.reset_idle(Duration::from_secs(3600));
    }

    async fn handle_terminal_input(&mut self, event: crossterm::event::Event) -> Result<bool> {
        let old_last_time = self.state.last_command_time;
        let control_flow = self.handle_event(ShellEvent::Input(event)).await?;
        self.apply_repl_control_flow(control_flow).await?;

        self.after_terminal_input(old_last_time);
        if self.ai_ui.input_preferences.ai_explanation {
            self.event_loop.reset_idle(Duration::from_secs(5));
        }
        Ok(true)
    }

    async fn apply_repl_control_flow(&mut self, mut control_flow: ReplControlFlow) -> Result<()> {
        loop {
            control_flow = match control_flow {
                ReplControlFlow::ReplayInput(event) => {
                    self.handle_event(ShellEvent::Input(event)).await?
                }
                ReplControlFlow::OpenCommandPalette => {
                    self.event_loop.pause_input();
                    let status_pause =
                        status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
                    let result = key_handlers::auxiliary::handle_open_command_palette(self).await;
                    drop(status_pause);
                    self.event_loop.resume_input();
                    result?
                }
                _ => break,
            };
        }
        match control_flow {
            ReplControlFlow::ReplayInput(_) | ReplControlFlow::OpenCommandPalette => {
                unreachable!("handled above")
            }
            ReplControlFlow::Continue => {}
            ReplControlFlow::ExecuteCurrentInput => {
                self.event_loop.pause_input();
                let status_pause =
                    status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
                let result = key_handlers::execution::handle_execute(self).await;
                drop(status_pause);

                result?;
                self.event_loop.resume_input();
            }
            ReplControlFlow::RunInteractive(closure) => {
                self.event_loop.pause_input();

                let mut execute_after = false;
                let mut renderer = TerminalRenderer::new();
                render::erase_prompt(self, &mut renderer);
                renderer.flush().ok();
                let raw_mode_pause = terminal_state::RawModePause::new();
                let status_pause =
                    status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
                match closure() {
                    Ok(Some(action)) => {
                        use crate::repl::state::InteractiveAction;
                        match action {
                            InteractiveAction::FileOpened(path) => self.shell.remember_file(path),
                            InteractiveAction::ChangeDirectory { path, draft } => {
                                use dsh_builtin::ShellProxy;
                                let previous = self.shell.get_current_dir().ok();
                                if let Some(command) = draft {
                                    match crate::proxy::resume::enter(self.shell, &path) {
                                        Ok(()) => self.replace_logical_input(command),
                                        Err(err) => {
                                            self.shell.print_error(format!("resume: {err}\r\n"))
                                        }
                                    }
                                } else if let Err(err) = self.shell.changepwd(&path) {
                                    self.shell.print_error(format!("cdf: {err}\r\n"));
                                }
                                // A hook may fail after chdir. Report the actual destination.
                                if let Ok(cwd) = self.shell.get_current_dir()
                                    && previous.as_ref() != Some(&cwd)
                                    && let Some(path) = cwd.to_str()
                                {
                                    renderer
                                        .write_all(&super::shell_integration::cwd_changed(path))
                                        .ok();
                                }
                            }
                            InteractiveAction::Patch {
                                backspace_count,
                                text,
                            } => {
                                if backspace_count > 0 {
                                    self.input.backspacen(backspace_count);
                                }
                                self.input.insert_str(&text);
                            }
                            InteractiveAction::ReplaceRange {
                                expected_input,
                                expected_cursor,
                                start,
                                end,
                                text,
                            } => {
                                crate::repl::state::apply_completion_range(
                                    &mut self.input,
                                    &expected_input,
                                    expected_cursor,
                                    start,
                                    end,
                                    &text,
                                );
                            }
                            InteractiveAction::ReplaceLogicalInput { text } => {
                                self.replace_logical_input(text);
                            }
                            InteractiveAction::ReplaceAllAndExecute { text } => {
                                self.replace_logical_input(text);
                                execute_after = true;
                            }
                        }
                        self.input.completion = None;
                        self.input.color_ranges = None;
                        self.discard_edited_history_draft();
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.shell
                            .print_error(format!("Interactive session failed: {error}\r\n"));
                    }
                }
                drop(raw_mode_pause);
                // Restore the scroll region before painting a draft that may
                // reach the bottom row reserved for the status line.
                drop(status_pause);

                render::redraw_prompt(self, &mut renderer);
                self.print_input(&mut renderer, true, !execute_after);
                renderer.flush().ok();
                if execute_after {
                    let _pause =
                        status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
                    key_handlers::execution::handle_execute(self).await?;
                }

                self.event_loop.resume_input();
            }
        }
        Ok(())
    }

    /// A whole-command selection replaces the continuation prefix too. Keep the
    /// previous logical draft together so a single undo can restore it.
    pub(super) fn replace_logical_input(&mut self, text: String) {
        self.state.placeholders = None;
        if !self.state.multiline_buffer.is_empty() {
            self.input
                .prepend_continuation(&self.state.multiline_buffer);
            self.state.multiline_buffer.clear();
        }
        self.input.reset(text);
        self.input.completion = None;
        self.ai_ui.last_input_change_time = Instant::now();
        self.ai_ui.current_ai_explanation = None;
    }

    fn after_terminal_input(&mut self, old_last_time: Option<Instant>) {
        let current_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
        if current_cwd != self.state.last_cwd {
            self.state.last_cwd = current_cwd;
            self.sync_input_preferences();
            if self.ai_ui.input_preferences.ai_backfill
                && self.ai_ui.input_preferences.suggestion_mode.is_enabled()
            {
                debug!(
                    "CWD changed to {:?}, triggering AI prefetch",
                    self.state.last_cwd
                );
                let files = self.get_directory_listing();
                let files = files.lines().map(String::from).collect();
                self.ai_ui.suggestion_manager.engine.prefetch(
                    Some(self.state.last_cwd.to_string_lossy().to_string()),
                    Arc::new(files),
                    Some(self.state.last_status),
                );
            }
        }

        if self.state.last_command_time != old_last_time {
            self.state.stopped_jobs_warned = false;
            self.terminal_ui.prompt.write().invalidate_git_cache();
            self.terminal_ui.prompt.read().trigger_git_check();
            // A new command ran; whatever hint the previous failure produced
            // is stale now.
            self.ai_ui.auto_fix_suggestion = None;
            if self.state.last_status != 0 {
                self.maybe_auto_fix_on_failure();
            } else {
                self.state.last_hinted_failure = None;
            }
        }
    }

    fn should_exit_event_loop(&mut self) -> bool {
        if !self.state.should_exit && self.shell.exited.is_none() {
            return false;
        }

        debug!("Shell exiting normally");
        if !self.shell.wait_jobs.is_empty() && !self.state.stopped_jobs_warned {
            self.shell
                .print_error("There are stopped jobs.\r\n".to_string());
            self.state.stopped_jobs_warned = true;
            self.state.should_exit = false;
            self.shell.exited = None;
            return false;
        }
        true
    }

    /// The event loop owns the inline prompt here, never a picker or foreground job.
    pub(crate) fn print_task_notices(&mut self, out: &mut impl std::io::Write) {
        if self.terminal_ui.columns == 0 {
            return;
        }
        if let Some(task) = &self.shell.background_task {
            let lines = task.take_notices();
            render::print_above_prompt(self, out, &lines);
        }
    }

    async fn handle_background_tick(&mut self) -> Result<()> {
        self.shell.environment.read().ensure_path_ghost_scan();
        self.save_history_periodic();
        self.schedule_command_timing_save();
        self.check_background_jobs(true).await?;
        {
            let mut renderer = TerminalRenderer::new();
            self.print_task_notices(&mut renderer);
            renderer.flush().ok();
        }

        if self.background_tasks.history_sync_last_check.elapsed() > Duration::from_secs(30) {
            self.background_tasks.io.schedule_history_sync(
                self.shell.cmd_history.as_ref(),
                self.shell.path_history.as_ref(),
            );
            self.background_tasks.history_sync_last_check = Instant::now();
        }

        let _ = self.shell.exec_input_timeout_hooks();
        self.services.prompt_refresh.schedule();
        self.refresh_status_line();
        // Cheap no-op when Herdr isn't active (`NullReporter::is_stale`
        // always answers "no"): catches the rare case where a transient
        // `herdr` failure dropped exactly the report that would have moved
        // the reported state off `Working`/`Blocked`.
        crate::agent_lifecycle::current(self.shell).reconcile_if_stale();
        Ok(())
    }

    pub(crate) fn schedule_command_timing_save(&mut self) {
        let Some(path) = self.services.command_timing.read().storage_path() else {
            return;
        };
        self.background_tasks
            .io
            .schedule_timing_save(&self.services.command_timing, path);
    }

    fn handle_background_io_event(&mut self, event: BackgroundIoEvent) {
        self.background_tasks.io.apply_event(
            event,
            self.shell.cmd_history.as_ref(),
            self.shell.path_history.as_ref(),
            &self.services.command_timing,
        );
    }

    /// Redraws the status line from cached state.
    ///
    /// Cheap and idempotent: `render` skips the write when nothing changed, so
    /// calling it on every 1-second tick costs nothing while the shell is idle.
    pub(crate) fn refresh_status_line(&mut self) {
        // Re-read the preference each time so `(pref-status-line t)` and
        // `reload` take effect without restarting the shell.
        let wanted = self
            .shell
            .environment
            .read()
            .completion_state
            .input_preferences
            .status_line;

        {
            let mut status = self.terminal_ui.status_line.borrow_mut();
            if status.is_enabled() != wanted {
                if !wanted {
                    // Turning it off has to give the row back.
                    let mut renderer = TerminalRenderer::new();
                    status.disarm(&mut renderer);
                    renderer.flush().ok();
                }
                status.set_enabled(wanted);
            }
            if !status.is_enabled() {
                return;
            }
        }

        let cron = self.shell.environment.read().cron_health.clone();
        let job_count = self.shell.wait_jobs.len();
        let (git, github) = {
            let prompt = self.terminal_ui.prompt.read();
            (
                prompt.get_git_status_cached(),
                prompt
                    .github_status
                    .as_ref()
                    .map(|status| status.read().clone()),
            )
        };

        let content = status_line::compose(&cron.read(), job_count, git.as_ref(), github.as_ref());

        let mut renderer = TerminalRenderer::new();
        self.terminal_ui
            .status_line
            .borrow_mut()
            .render(&mut renderer, &content);
        renderer.flush().ok();
    }

    /// Files a finished scheduled run and, if its policy says so, tells the
    /// user about it.
    fn handle_git_refresh_request(&mut self) {
        let now = Instant::now();
        let is_throttled = self.background_tasks.last_git_update.is_some_and(|last| {
            now.duration_since(last) < Duration::from_millis(GIT_STATUS_THROTTLE_MS)
        });
        if is_throttled
            || self
                .background_tasks
                .git_task_inflight
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return;
        }

        self.background_tasks.last_git_update = Some(now);
        // One immutable runtime for the whole refresh unit: the root lookup
        // and the status lookup share PATH, child environment, and cwd, and
        // publish under one probe epoch so a stale task can never overwrite
        // a newer runtime's root or status.
        let runtime = {
            let cwd = self.terminal_ui.prompt.read().current_path().to_path_buf();
            crate::prompt::PromptRuntimeSnapshot::from_environment(
                &self.shell.environment.read(),
                cwd,
            )
        };
        let runtime = Arc::new(runtime);
        let epoch = self
            .terminal_ui
            .prompt
            .write()
            .observe_runtime_identity(runtime.identity());
        if !self
            .terminal_ui
            .prompt
            .write()
            .try_begin_probe(crate::prompt::PromptProbe::Git, epoch)
        {
            self.background_tasks
                .git_task_inflight
                .store(false, Ordering::SeqCst);
            return;
        }
        let needs_root = self.terminal_ui.prompt.read().needs_git_check;
        let status_fallback_root = self.terminal_ui.prompt.read().git_root_path();
        let prompt = Arc::clone(&self.terminal_ui.prompt);
        let inflight = Arc::clone(&self.background_tasks.git_task_inflight);
        tokio::spawn(async move {
            let looked_up_root = if needs_root {
                Some(crate::prompt::find_git_root_async(Arc::clone(&runtime)).await)
            } else {
                None
            };
            let status_target: Option<std::path::PathBuf> = match &looked_up_root {
                Some(root) => root.clone(),
                None => status_fallback_root,
            };
            let status = match &status_target {
                Some(path) => crate::prompt::fetch_git_status_async(&runtime, path).await,
                None => None,
            };
            {
                let mut prompt = prompt.write();
                // Stale epoch: a newer runtime already published; drop
                // everything instead of overwriting it.
                if !prompt.finish_probe(crate::prompt::PromptProbe::Git, epoch) {
                    inflight.store(false, Ordering::SeqCst);
                    return;
                }
                // Same-runtime guard for a cwd move the epoch has not
                // observed yet: never publish another directory's state.
                if prompt.current_path().to_path_buf() != *runtime.current_dir() {
                    inflight.store(false, Ordering::SeqCst);
                    return;
                }
                if let Some(root) = looked_up_root {
                    prompt.update_git_root(root);
                }
                if let Some(status) = status
                    && prompt.git_root_path().as_ref() == status_target.as_ref()
                {
                    prompt.update_git_status(Some(status));
                }
            }
            inflight.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn handle_completion_refresh(&mut self) {
        // A ready PATH (including empty) changes analysis even without a keystroke.
        // Recompute from current text/history; never accept a stale worker's input.
        self.ai_ui.last_analyzed_input.clear();
        let mut renderer = TerminalRenderer::new();
        self.print_input(&mut renderer, false, true);
        renderer.flush().ok();
    }

    fn handle_ai_event(&mut self, event: AiEvent) {
        match event {
            AiEvent::AutoFix(fix) => {
                // An async AI fix can outlive the failure it was computed for;
                // showing it against a newer command would be misleading.
                if fix.command_time != self.state.last_command_time {
                    return;
                }
                self.ai_ui.auto_fix_suggestion = Some(fix);
                if self.input.as_str().is_empty() {
                    let mut renderer = TerminalRenderer::new();
                    self.print_input(&mut renderer, false, false);
                    renderer.flush().ok();
                }
            }
            AiEvent::CommandExplanation { input, explanation } => {
                if self.input.as_str() == input {
                    self.ai_ui.current_ai_explanation = Some(explanation);
                    self.ai_ui.explanation_dirty = true;
                }
            }
            AiEvent::CommandExplanationError { input } => {
                if self.ai_ui.pending_ai_explanation_input.as_deref() == Some(input.as_str()) {
                    self.ai_ui.pending_ai_explanation_input = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod completion_replay_tests {
    use super::*;
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    #[tokio::test]
    async fn resuming_the_repl_keeps_its_original_cron_runner() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("cron");
        let mut shell = Shell::new(crate::environment::Environment::new());
        let mut repl = Repl::new(&mut shell);
        repl.start_cron_runner(&state_dir);
        let runner = repl
            .background_tasks
            .cron_task
            .as_ref()
            .unwrap()
            .abort_handle();

        repl.start_cron_runner(&state_dir);
        assert_eq!(
            repl.background_tasks.cron_task.as_ref().unwrap().id(),
            runner.id()
        );
        drop(repl);
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while !runner.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dropping the REPL stops its original driver");
    }

    #[tokio::test]
    async fn terminal_errors_reach_the_shell_but_closed_input_ends_normally() {
        let mut shell = Shell::new(crate::environment::Environment::new());
        let mut repl = Repl::new(&mut shell);
        let error = std::io::Error::other("terminal read failed");
        let result = repl
            .handle_loop_event(event_loop::LoopEvent::TerminalError(error))
            .await;
        assert!(result.unwrap_err().is::<std::io::Error>());
        assert!(
            !repl
                .handle_loop_event(event_loop::LoopEvent::TerminalClosed)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn replayed_paste_keeps_snippet_fields_in_character_coordinates() {
        let mut shell = Shell::new(crate::environment::Environment::new_synthetic());
        let mut repl = Repl::new(&mut shell);
        let (text, spans) = placeholder::expand("echo {{one}} / {{two}} / {{three}}");
        repl.input.reset(text);
        repl.state.placeholders = placeholder::PlaceholderState::new(&spans, 0);
        repl.input.move_to(spans[0].start);
        for text in ["日\r\n", "本", ""] {
            repl.apply_repl_control_flow(ReplControlFlow::ReplayInput(Event::Paste(text.into())))
                .await
                .unwrap();
        }
        repl.handle_key_event(&KeyEvent::new(KeyCode::Char('n'), KeyModifiers::ALT))
            .await
            .unwrap();
        repl.input.insert('Z');
        assert_eq!(repl.input.as_str(), "echo 日\n本 / Z / ");
        repl.handle_key_event(&KeyEvent::new(KeyCode::Char('p'), KeyModifiers::ALT))
            .await
            .unwrap();
        assert_eq!(repl.input.cursor(), spans[0].start);
    }

    #[tokio::test]
    async fn chooser_replays_paste_and_edit_keys_through_normal_editor() {
        let mut shell = Shell::new(crate::environment::Environment::new());
        let mut repl = Repl::new(&mut shell);
        repl.input.reset("cat al".into());
        repl.apply_repl_control_flow(ReplControlFlow::ReplayInput(Event::Paste("pine".into())))
            .await
            .unwrap();
        assert_eq!(repl.input.as_str(), "cat alpine");
        repl.apply_repl_control_flow(ReplControlFlow::ReplayInput(Event::Key(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::CONTROL,
        ))))
        .await
        .unwrap();
        assert_eq!(repl.input.as_str(), "cat alpine");
        assert_eq!(repl.input.cursor(), 0);
        repl.input.move_to_end();
        repl.apply_repl_control_flow(ReplControlFlow::ReplayInput(Event::Key(KeyEvent::new(
            KeyCode::Backspace,
            KeyModifiers::NONE,
        ))))
        .await
        .unwrap();
        assert_eq!(repl.input.as_str(), "cat alpin");
    }
}
