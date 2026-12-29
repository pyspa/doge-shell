//! Persist directory history, command input and outcomes for shell sessions.

use super::{HistoryMetadata, current_cwd};
use crate::shell::Shell;
use tracing::debug;

impl Shell {
    pub(crate) fn save_directory_history(&self) {
        // Wait for an in-flight directory write before the process exits.
        if let Some(history) = &self.path_history
            && let Err(err) = history.lock().save()
        {
            tracing::warn!("Failed to save directory history: {err}");
        }
    }

    pub(crate) fn record_command_input(&self, input: &str) {
        if crate::history::is_command_history_input(input) {
            self.record_confirmed_input(input);
        }
    }

    fn record_confirmed_input(&self, input: &str) {
        let Some(history) = &self.cmd_history else {
            return;
        };
        let command = self
            .environment
            .read()
            .policy_state
            .secret_manager
            .process_for_history(input);
        if let Some(command) = command
            && let Err(err) = history.lock().write_confirmed_command(&command)
        {
            debug!("Failed to write history: {err}");
        }
    }

    pub fn record_history_outcome(
        &mut self,
        input: &str,
        exit_code: i32,
        duration: std::time::Duration,
        output: Option<&str>,
    ) {
        self.record_history_outcome_at(input, exit_code, duration, output, current_cwd());
    }

    /// Use the directory captured before evaluation, including for commands
    /// such as `cd` that change the shell's working directory.
    pub(crate) fn record_history_outcome_at(
        &self,
        input: &str,
        exit_code: i32,
        duration: std::time::Duration,
        output: Option<&str>,
        cwd: Option<String>,
    ) {
        if crate::history::is_command_history_input(input) {
            self.record_confirmed_outcome(input, exit_code, duration, output, cwd);
        }
    }

    /// The output pipe ran this command under /bin/sh. A leading `!` there
    /// denotes negation, so it must not be interpreted as a dogesh chat turn.
    pub(crate) fn record_pipe_command(
        &self,
        command: &str,
        exit_code: i32,
        duration: std::time::Duration,
        output: &str,
    ) {
        self.record_confirmed_input(command);
        self.record_confirmed_outcome(command, exit_code, duration, Some(output), current_cwd());
    }

    fn record_confirmed_outcome(
        &self,
        input: &str,
        exit_code: i32,
        duration: std::time::Duration,
        output: Option<&str>,
        cwd: Option<String>,
    ) {
        let Some(history) = &self.cmd_history else {
            return;
        };

        let (processed, ledger_mode, filtered_output) = {
            let env = self.environment.read();
            let ledger_mode = env.command_ledger_mode();
            (
                env.policy_state.secret_manager.process_for_history(input),
                ledger_mode,
                (ledger_mode == crate::history::CommandLedgerMode::Output)
                    .then(|| {
                        output.map(|value| env.policy_state.secret_manager.redact_command(value))
                    })
                    .flatten(),
            )
        };
        let Some(command) = processed else {
            return;
        };

        let hostname = nix::unistd::gethostname()
            .ok()
            .map(|hostname| hostname.to_string_lossy().into_owned());

        let metadata = HistoryMetadata {
            exit_code: Some(exit_code),
            duration_ms: Some(duration.as_millis() as u64),
            cwd,
            session_id: Some(self.session_id.clone()),
            hostname,
            started_at: chrono::Utc::now().timestamp() - duration.as_secs() as i64,
            author: self
                .environment
                .read()
                .get_var("DOGESH_COMMAND_AUTHOR")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "human".to_string()),
            output: filtered_output,
            ledger_mode,
        };

        let mut history = history.lock();
        let _ = history.record_confirmed_outcome(&command, metadata);
    }
}
