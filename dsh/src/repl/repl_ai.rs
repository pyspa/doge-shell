//! AI-adjacent `Repl` methods that don't belong in the main event loop:
//! failure auto-fix (deterministic and AI), inline ghost-text suggestions,
//! the `|?`/`|!`/`??` pipe patterns (detect + run), and `!sudo` toggling.
use super::Repl;
use super::input_analysis;
use super::terminal_state;
use super::{AI_PIPE_OUTPUT_CHARS, AiEvent, AutoFixKind, AutoFixSuggestion};

use crate::ai_features;
use crate::completion::shell_token::{self, SeparatorMode};
use crate::terminal::renderer::TerminalRenderer;
use anyhow::Result;
use crossterm::queue;
use crossterm::style::Print;
use crossterm::terminal::{Clear, ClearType};
use dsh_builtin::execute_chat_message;
use dsh_types::Context;
use dsh_types::quick_fix::{DeterministicQuickFixProvider, QuickFixProvider};
use nix::unistd::getpid;
use std::sync::Arc;
use std::time::Instant;

const AUTO_FIX_BLOCKLIST: &[&str] = &["gco"];

/// Quiet period before the AI ghost-text backfill is allowed to fire.
const AI_BACKFILL_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(400);

pub fn get_directory_listing_content(path: &std::path::Path) -> Vec<String> {
    crate::ai_features::directory_listing_entries(path)
}

impl<'a> Repl<'a> {
    /// Automatic hint path, called after a failed command.
    ///
    /// The noise gate covers everything automatic, AI included: an interrupt
    /// or a `grep` miss is not a failure worth spending a request on. The
    /// manual Alt-f binding calls `trigger_auto_fix` directly and bypasses all
    /// of this.
    pub(crate) fn maybe_auto_fix_on_failure(&mut self) {
        if !self.ai_ui.input_preferences.failure_hint {
            return;
        }
        let command = self.state.last_command_string.clone();
        let status = self.state.last_status;
        if !super::failure_hint::should_offer_hint(
            &command,
            status,
            self.state.last_hinted_failure.as_ref(),
        ) {
            return;
        }
        self.state.last_hinted_failure = Some((command, status));
        self.trigger_auto_fix();
    }

    /// Point at the manual AI actions, when they are opted in and available.
    ///
    /// Replaces the line `execute_shell_command` used to print after every
    /// failure; it has to fire on every path that produces no applicable fix,
    /// including a blocked or failed AI request.
    fn send_diagnose_hint(&self, command_time: Option<Instant>) {
        if self.ai_ui.input_preferences.auto_diagnose && self.ai_service().is_some() {
            let _ = self.ai_ui.ai_tx.send(AiEvent::AutoFix(AutoFixSuggestion {
                replacement: String::new(),
                title: None,
                kind: AutoFixKind::DiagnoseHintOnly,
                command_time,
            }));
        }
    }

    pub(crate) fn trigger_auto_fix(&self) {
        if self.state.last_status == 0 || self.state.last_command_string.is_empty() {
            return;
        }

        let command = self.state.last_command_string.clone();
        let status = self.state.last_status;
        // Both streams, not just whichever one happened to be non-empty: a
        // command that logs progress on stdout and the error on stderr used to
        // reach the fixer with the progress log alone.
        let output = crate::ai_features::resolve_last_failure(
            &self.shell.environment.read(),
            Some((command.as_str(), status)),
        )
        .map(|failure| failure.output)
        .unwrap_or_default();

        let command_time = self.state.last_command_time;
        // Only the most recent block can identify this run. The diagnostic
        // fallback above can include output from an older invocation.
        let rust_fix = self
            .shell
            .environment
            .read()
            .session_output_state
            .command_blocks
            .get(1)
            .filter(|block| block.command == command && block.exit_code == status)
            .and_then(|block| {
                dsh_types::quick_fix::rust_test_fix(block, std::env::current_dir().ok().as_deref())
            });
        if let Some(fix) = rust_fix.or_else(|| {
            DeterministicQuickFixProvider
                .suggest(&command, status, &output)
                .into_iter()
                .next()
        }) {
            let _ = self.ai_ui.ai_tx.send(AiEvent::AutoFix(AutoFixSuggestion {
                replacement: fix.replacement,
                title: Some(fix.title),
                kind: AutoFixKind::QuickFix,
                command_time,
            }));
            return;
        }

        if self.ai_ui.input_preferences.auto_fix
            && let Some(service) = self.ai_service()
            && !is_auto_fix_blocked(&command)
        {
            let service = service.clone();
            let tx = self.ai_ui.ai_tx.clone();
            let diagnose_hint = self.ai_ui.input_preferences.auto_diagnose;

            tokio::spawn(async move {
                match crate::ai_features::fix_command(service.as_ref(), &command, status, &output)
                    .await
                {
                    Ok(fixed) => {
                        let _ = tx.send(AiEvent::AutoFix(AutoFixSuggestion {
                            replacement: fixed,
                            title: None,
                            kind: AutoFixKind::AiFix,
                            command_time,
                        }));
                    }
                    // The request failed (offline, rate limited). Fall back to
                    // the manual-action hint rather than saying nothing.
                    Err(err) => {
                        tracing::debug!("auto fix request failed: {err}");
                        if diagnose_hint {
                            let _ = tx.send(AiEvent::AutoFix(AutoFixSuggestion {
                                replacement: String::new(),
                                title: None,
                                kind: AutoFixKind::DiagnoseHintOnly,
                                command_time,
                            }));
                        }
                    }
                }
            });
            return;
        }

        // No deterministic fix and no automatic AI fix on the way — including
        // a blocklisted command or auto-fix being off.
        self.send_diagnose_hint(command_time);
    }

    pub(crate) fn inline_ai_pending(&self) -> bool {
        self.automatic_suggestion_allowed()
            && self.ai_ui.suggestion_manager.engine.ai_pending()
            && super::completion::automatic_shell_region(
                &self.state.logical_input(self.input.as_str()),
            )
    }

    pub(crate) fn refresh_inline_suggestion(&mut self, allow_ai: bool) -> bool {
        use crate::completion::integrated::CompletionInput;
        self.sync_input_preferences();
        if self.has_forced_inline_suggestion() {
            return false;
        }
        let current_input = self.input.as_str();
        let logical_input = self.state.logical_input(current_input);
        let automatic = self.automatic_suggestion_allowed();
        let Some(logical_source) = automatic
            .then(|| CompletionInput::at_end(&logical_input))
            .filter(super::completion::automatic_shell_region_for)
        else {
            let mcp = (automatic && current_input == logical_input)
                .then(|| super::completion::mcp_form_suggestion(current_input))
                .flatten();
            let changed =
                self.input.completion != mcp || self.ai_ui.suggestion_manager.active.is_some();
            self.input.completion = mcp;
            self.ai_ui.suggestion_manager.clear();
            return changed;
        };

        let completion_input = crate::parser::check::join_continued_lines(&logical_input);
        // Joining a continued line changes the coordinates of the raw word.
        let source = if completion_input == logical_input {
            logical_source
        } else {
            CompletionInput::at_end(&completion_input)
        };
        let completion_cursor = source.cursor();
        let restricted_abbr = self
            .completion_ui
            .integrated_completion
            .restricted_abbr_at(&completion_input, completion_cursor);
        let history = &mut self.ai_ui.suggestion_manager.engine;
        let history_ref = self.shell.cmd_history.as_ref();
        let mut history_suffix = |prefix: &str| {
            if restricted_abbr {
                return None;
            }
            history
                .predict_history(prefix, prefix.chars().count(), history_ref)
                .into_iter()
                .next()
                .and_then(|state| state.full.strip_prefix(prefix).map(str::to_owned))
        };
        let next = if current_input.is_empty() {
            None
        } else if let Some(suffix) = history_suffix(&logical_input).or_else(|| {
            (completion_input != logical_input)
                .then(|| history_suffix(&completion_input))
                .flatten()
        }) {
            Some(format!("{current_input}{suffix}"))
        } else {
            let current_dir = self.terminal_ui.prompt.read().current_path().to_path_buf();
            let engine = &self.completion_ui.integrated_completion;
            self.sync_completion_jobs();
            engine
                .ghost_for_input(&source, &current_dir, self.shell.cmd_history.as_ref())
                .or_else(|| super::completion::filesystem_suggestion(self, &source, &current_dir))
                .and_then(|full| {
                    let suffix = full.strip_prefix(completion_input.as_ref())?;
                    if suffix.is_empty() {
                        return None;
                    }
                    Some(if completion_input == current_input {
                        full
                    } else {
                        format!("{current_input}{suffix}")
                    })
                })
        };
        let changed = self.input.completion != next;
        self.input.completion = next;
        if self.input.completion.is_some() {
            self.ai_ui.suggestion_manager.clear();
            return changed;
        }
        if restricted_abbr {
            return self.ai_ui.suggestion_manager.update_candidates(Vec::new()) || changed;
        }
        if !allow_ai {
            return changed;
        }

        let mut candidates = Vec::new();
        let logical_input = self.state.logical_input(self.input.as_str());
        let cursor_pos = logical_input.chars().count();
        let history_ref = self.shell.cmd_history.as_ref();
        // If no deterministic candidates are available, try AI with full context.
        //
        // Debounced: this runs on every keystroke, and the refresh tick calls it
        // again once typing stops, so waiting for a quiet moment costs no
        // suggestions but stops a request per character.
        if self.ai_ui.input_preferences.ai_backfill
            && !self.shell.environment.read().path_ghost_pending()
            && self.ai_ui.last_input_change_time.elapsed() >= AI_BACKFILL_DEBOUNCE
        {
            let (cwd, files) = {
                self.trigger_file_context_update();
                let cache = self.services.file_context.read();
                (
                    Some(cache.path.to_string_lossy().to_string()),
                    cache.files.clone(),
                )
            };

            if let Some(state) = self
                .ai_ui
                .suggestion_manager
                .engine
                .ai_suggestion_with_context(
                    &logical_input,
                    cursor_pos,
                    history_ref,
                    cwd,
                    files,
                    Some(self.state.last_status),
                )
            {
                candidates.push(state);
            }
        }

        self.ai_ui.suggestion_manager.update_candidates(candidates) || changed
    }

    pub(crate) async fn force_ai_suggestion(&mut self) -> bool {
        // Hold the current shared service before collecting any user context.
        // The holders exist even when their shared client slot is unavailable.
        let Some(service) = self.ai_service() else {
            return false;
        };
        self.completion_ui.completion.clear();
        self.ai_ui.suggestion_manager.clear();

        self.sync_input_preferences();
        let history_ref = self.shell.cmd_history.as_ref();
        let current_input = self.input.to_string();
        let cursor_pos = self.input.cursor();

        // For forced suggestion, we can trigger update and wait a bit or just use cache
        // But since we are allowed to await here, we can actually wait for the result
        // or just use spawn_blocking locally if we want fresh results.
        // For consistency, let's update cache synchronously-ish (blocking local thread is fine as it's async task)
        // actually `force_ai_suggestion` loop waits for AI.

        let (cwd, files) = {
            let cache = self.services.file_context.clone();
            let (cwd, files) = tokio::task::spawn_blocking(move || {
                let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
                // Reuse the logic? Or just force update cache?
                let files = get_directory_listing_content(&cwd);

                // Update cache while we are at it
                {
                    let mut w = cache.write();
                    w.path = cwd.clone();
                    w.files = Arc::new(files.clone());
                    w.updated_at = Some(Instant::now());
                }
                (Some(cwd.to_string_lossy().to_string()), Arc::new(files))
            })
            .await
            .unwrap_or_default();
            (cwd, files)
        };

        let start = std::time::Instant::now();
        let timeout = std::time::Duration::from_secs(15);
        let last_status = self.state.last_status;
        let engine = &self.ai_ui.suggestion_manager.engine;

        tracing::debug!("force_ai_suggestion: waiting for response...");

        // The backend fills a cache from its own worker, and there is no
        // "ready" signal to await - `AiSuggestionBackend`'s `Notify` is the
        // request doorbell, not a result one - so this still polls. What
        // changed is that it no longer polls *deaf*: fifteen seconds used to
        // pass with the REPL reading no keys and then giving up silently.
        let poll = async {
            loop {
                if let Some(state) = engine.ai_suggestion_with_context(
                    &current_input,
                    cursor_pos,
                    history_ref,
                    cwd.clone(),
                    files.clone(),
                    Some(last_status),
                ) {
                    return Some(state);
                }
                if start.elapsed() > timeout {
                    return None;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        };

        let outcome =
            crate::ai_features::await_with_progress("🤖 Thinking...", service.as_ref(), poll).await;

        match outcome {
            Some(Some(state)) => {
                tracing::debug!("force_ai_suggestion: got state {:?}", state);
                self.input.completion = None;
                self.ai_ui.forced_suggestion_revision = Some(self.input.edit_revision());
                self.ai_ui.suggestion_manager.update_candidates(vec![state]);
                return true;
            }
            Some(None) => {
                tracing::warn!("force_ai_suggestion: timeout");
                // Saying nothing looked like a broken key.
                let mut renderer = TerminalRenderer::new();
                queue!(renderer, Print("no AI suggestion within 15s\r\n")).ok();
                renderer.flush().ok();
            }
            // Cancelled: `await_with_progress` has already said so.
            None => {}
        }

        self.ai_ui.suggestion_manager.active.is_some()
    }

    pub(super) async fn toggle_sudo(&mut self) -> Result<()> {
        input_analysis::toggle_sudo(self).await
    }

    /// Get directory listing for AI context
    pub(super) fn get_directory_listing(&self) -> String {
        get_directory_listing_content(std::path::Path::new(".")).join("\n")
    }

    pub(super) async fn expand_smart_pipe(&self, query: &str) -> Result<Option<String>> {
        let service = self
            .ai_service()
            .ok_or_else(|| anyhow::anyhow!("AI client not configured"))?;
        let _status_pause =
            crate::repl::status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
        ai_features::await_with_progress(
            "Expanding smart pipe",
            service.as_ref(),
            ai_features::expand_smart_pipe(service.as_ref(), query),
        )
        .await
        .transpose()
    }

    pub(super) async fn run_generative_command(&self, query: &str) -> Result<Option<String>> {
        let service = self
            .ai_service()
            .ok_or_else(|| anyhow::anyhow!("AI client not configured"))?;
        let _status_pause =
            crate::repl::status_line::StatusLinePause::new(self.terminal_ui.status_line.clone());
        ai_features::await_with_progress(
            "Generating command",
            service.as_ref(),
            ai_features::run_generative_command(service.as_ref(), query),
        )
        .await
        .transpose()
    }

    /// Detect AI Output Pipe pattern: `command |! "query"`
    /// Returns (command, query) if pattern is found
    pub(crate) fn detect_ai_pipe(&self) -> Option<(String, String)> {
        crate::ai_task_input::output_pipe(self.input.as_str())
            .map(|(command, query)| (command.to_owned(), query.to_owned()))
    }

    /// Execute command, capture output, and send to AI for analysis
    pub(super) async fn run_ai_pipe(&mut self, command: String, query: String) -> Result<()> {
        let mut renderer = TerminalRenderer::new();
        queue!(renderer, Print("\r\n🔄 Running command...\r\n")).ok();
        renderer.flush().ok();

        // Snapshot the logical exported environment first, then drop the lock
        // before spawning: the child sees only `child_process_env()` via
        // `env_clear`, never the process-global environment.
        let child_env = self.shell.environment.read().child_process_env();
        // Cooked mode for the capture: with raw mode on, ISIG is off and a
        // Ctrl-C never becomes SIGINT, so a command that does not exit on its
        // own (`tail -f log |! x`) would freeze the REPL.
        let raw_mode_pause = terminal_state::RawModePause::new();
        let started = Instant::now();
        let output = super::ai_pipe::capture(
            crate::process::isolated_shell::command(&command, &child_env),
            super::ai_pipe::AI_PIPE_CAPTURE_BYTES,
        );
        drop(raw_mode_pause);
        // Always consume the flag, even when the child exited normally.
        let got_sigint = crate::process::signal::check_and_clear_sigint();
        let interrupted = super::ai_pipe::was_interrupted(got_sigint, output.as_ref().ok());
        let result = output.map(|captured| {
            use std::os::unix::process::ExitStatusExt;
            let code = captured
                .status
                .code()
                .unwrap_or_else(|| captured.status.signal().map_or(1, |s| 128 + s));
            let combined = if captured.stderr.is_empty() {
                captured.stdout
            } else if captured.stdout.is_empty() {
                captured.stderr
            } else {
                format!(
                    "STDOUT:\n{}\n\nSTDERR:\n{}",
                    captured.stdout, captured.stderr
                )
            };
            self.shell
                .record_pipe_command(&command, code, started.elapsed(), &combined);
            (combined, code)
        });
        if interrupted {
            queue!(
                renderer,
                Print("\r\n⚠️ Interrupted; nothing sent to AI\r\n")
            )
            .ok();
            self.print_prompt(&mut renderer);
            renderer.flush().ok();
            return Ok(());
        }

        let (combined_output, exit_code) = match result {
            Ok(output) => output,
            Err(e) => {
                queue!(
                    renderer,
                    Print(format!("❌ Failed to execute command: {}\r\n", e))
                )
                .ok();
                renderer.flush().ok();
                return Ok(());
            }
        };

        // Check if AI service is available
        let Some(_service) = self.ai_service() else {
            queue!(
                renderer,
                Print(format!(
                    "❌ AI service is not configured. {}\r\n",
                    self.shell.environment.read().ai_readiness_hint()
                ))
            )
            .ok();
            renderer.flush().ok();
            return Ok(());
        };

        queue!(renderer, Print("🤖 Analyzing output...\r\n")).ok();
        renderer.flush().ok();

        // Call unified AI entry point
        queue!(renderer, Print("\r")).ok();
        queue!(renderer, Clear(ClearType::CurrentLine)).ok();

        // Keep both ends so an error at the tail of a long log still reaches
        // the model.
        let bounded_output =
            dsh_openai::turn::truncate_middle(&combined_output, AI_PIPE_OUTPUT_CHARS);
        let message = format!(
            "Shell command: `{}`\n\nOutput:\n```\n{}\n```\n\nQuery: {}",
            command, bounded_output, query
        );

        let ctx = Context::new_safe(getpid(), getpid(), true);
        // Unlike the `!` prefix path in `eval_str`, nothing on this route
        // disables raw mode before the chat call - streaming's incremental
        // `write_stdout` calls need cooked mode for their newlines to land
        // as real line breaks instead of a staircase.
        let raw_mode_pause = terminal_state::RawModePause::new();
        let lifecycle = crate::agent_lifecycle::current(self.shell);
        let _turn = lifecycle.begin_turn();
        execute_chat_message(&ctx, &mut *self.shell, &message, None);
        drop(raw_mode_pause);

        self.state.last_status = exit_code;
        self.state.last_command_string = command;

        renderer.flush().ok();
        self.print_prompt(&mut renderer);
        renderer.flush().ok();

        Ok(())
    }
}

fn is_auto_fix_blocked(input: &str) -> bool {
    shell_token::tokenize(input, SeparatorMode::Parser)
        .into_iter()
        .next()
        .is_some_and(|command| AUTO_FIX_BLOCKLIST.contains(&command.raw.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::tempdir;

    #[test]
    fn auto_fix_blocklist_uses_shell_command_token() {
        assert!(is_auto_fix_blocked("gco"));
        assert!(is_auto_fix_blocked(" gco"));
        assert!(is_auto_fix_blocked("gco\tmain"));

        assert!(!is_auto_fix_blocked(r#""gco" main"#));
        assert!(!is_auto_fix_blocked("cmd | gco"));
        assert!(!is_auto_fix_blocked(""));
        assert!(!is_auto_fix_blocked("   "));
    }

    #[test]
    fn test_get_directory_listing_content() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("a_file.txt");
        let dir_path = dir.path().join("b_dir");
        let hidden_path = dir.path().join(".hidden");

        File::create(&file_path).unwrap();
        std::fs::create_dir(&dir_path).unwrap();
        File::create(&hidden_path).unwrap();

        let listing = get_directory_listing_content(dir.path());

        // Expected: "b_dir/", "a_file.txt" (sorted: directories might come first based on sort logic)
        // Sort logic: (true, false) -> Less (dir < file). So dirs come first.
        // b_dir is dir, a_file is file. b_dir should be first.

        assert_eq!(listing.len(), 2);
        assert!(listing.contains(&"b_dir/".to_string()));
        assert!(listing.contains(&"a_file.txt".to_string()));
        assert_eq!(listing[0], "b_dir/");
    }

    use crate::ai_features::AiService;
    use crate::environment::Environment;
    use crate::shell::Shell;
    use async_trait::async_trait;
    use serde_json::Value; // Add missing imports if needed

    struct MockAiService {
        response: String,
    }

    impl MockAiService {
        fn new(response: &str) -> Self {
            Self {
                response: response.to_string(),
            }
        }
    }

    #[async_trait]
    impl AiService for MockAiService {
        async fn send_request(
            &self,
            _messages: Vec<Value>,
            _temperature: Option<f64>,
        ) -> Result<String> {
            Ok(self.response.clone())
        }
    }

    #[tokio::test]
    async fn rust_fix_reaches_the_input_suggestion_without_ai() {
        let mut shell = Shell::new(crate::environment::Environment::new_isolated());
        let command = "cargo test -p example --lib";
        let mut failed =
            dsh_types::command_block::CommandBlock::new(command.into(), None, 101, 0, &[], None);
        failed.stdout="running 1 test\ntest m::case ... FAILED\nfailures:\nfailures:\n    m::case\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s".into();
        failed.stderr =
            "Running unittests src/lib.rs\nerror: test failed, to rerun pass `-p example --lib`"
                .into();
        shell
            .environment
            .write()
            .session_output_state
            .command_blocks
            .push(failed);
        let mut repl = Repl::new(&mut shell);
        repl.state.last_command_string = command.into();
        repl.state.last_status = 101;
        repl.trigger_auto_fix();
        let event =
            tokio::time::timeout(std::time::Duration::from_secs(2), repl.event_loop.recv_ai())
                .await
                .unwrap();
        let Some(AiEvent::AutoFix(fix)) = event else {
            panic!("missing suggestion")
        };
        assert_eq!(
            fix.replacement,
            "cargo test -p example --lib 'm::case' -- --exact"
        );
    }

    #[tokio::test]
    async fn test_trigger_auto_fix_success() {
        use crate::environment::Environment;

        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        // The injected mock below is only reached when a client is
        // configured: give the shared slot a key first.
        shell
            .environment
            .write()
            .set_shell_var("AI_CHAT_API_KEY".into(), "test-key".into());
        // Ghost initialization also sees the configured slot. Keep any incidental request local.
        shell
            .environment
            .write()
            .set_shell_var("AI_CHAT_ALLOW_INSECURE_HTTP".into(), "true".into());
        shell
            .environment
            .write()
            .set_shell_var("AI_CHAT_BASE_URL".into(), "http://127.0.0.1:9/v1".into());
        let mut repl = Repl::new(&mut shell);

        // Setup mock AI service
        let service = Arc::new(MockAiService::new(r#"{"command": "ls", "args": ["-la"]}"#));
        repl.services.ai = Some(service);

        // Setup failed state
        repl.state.last_command_string = "lss -la".to_string();
        repl.state.last_status = 127;

        // Enable auto_fix
        repl.ai_ui.input_preferences.auto_fix = true;

        repl.trigger_auto_fix();

        // Wait for the background task to complete and send the result
        if let Some(AiEvent::AutoFix(fix)) = repl.event_loop.recv_ai().await {
            repl.ai_ui.auto_fix_suggestion = Some(fix);
        }

        let fix = repl
            .ai_ui
            .auto_fix_suggestion
            .take()
            .expect("auto fix expected");
        assert_eq!(fix.replacement, "\"ls\" -la");
        assert_eq!(fix.kind, crate::repl::AutoFixKind::AiFix);
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_with_double_quoted_query() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input
            .reset("ls -la |! \"show largest files\"".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_some());
        let (command, query) = result.unwrap();
        assert_eq!(command, "ls -la");
        assert_eq!(query, "show largest files");
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_with_single_quoted_query() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input
            .reset("docker ps |! 'find running containers'".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_some());
        let (command, query) = result.unwrap();
        assert_eq!(command, "docker ps");
        assert_eq!(query, "find running containers");
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_with_unquoted_query() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input.reset("cat file.txt |! summarize".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_some());
        let (command, query) = result.unwrap();
        assert_eq!(command, "cat file.txt");
        assert_eq!(query, "summarize");
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_empty_query() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input.reset("ls -la |! ".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_empty_command() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input.reset("|! \"query\"".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_no_pattern() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        for input in ["ls -la | grep foo", "| cat |! explain"] {
            repl.input.reset(input.to_owned());
            assert!(repl.detect_ai_pipe().is_none(), "{input}");
        }
    }

    #[tokio::test]
    async fn test_detect_ai_pipe_complex_command() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);

        repl.input
            .reset("kubectl get pods -n default |! \"問題のあるPodを見つけて\"".to_string());
        let result = repl.detect_ai_pipe();
        assert!(result.is_some());
        let (command, query) = result.unwrap();
        assert_eq!(command, "kubectl get pods -n default");
        assert_eq!(query, "問題のあるPodを見つけて");
    }
}
