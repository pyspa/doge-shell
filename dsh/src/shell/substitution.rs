//! Deferred substitution bodies: authorize-then-run for `$(...)`.
//!
//! Every body executes in a re-exec helper (a fresh `dogesh` process running
//! the structured plan through the shared gate → materialize → authorize →
//! launch evaluator), never in a `fork()` child and never in-process. The
//! parent only moves pipes: it hands the helper its stdout target and reads
//! the capture pipe.
//!
//! Process substitution (`<(...)` / `>(...)`) lives in
//! `super::process_substitution`; this module re-exports its resource types
//! so existing `substitution::` paths keep resolving.
//!
//! Skipped branches (`false && $(...)`) spawn nothing: gating is checked in
//! the parent before any pipe or helper exists, and the helper re-checks
//! inner `&&`/`||` itself.

use super::authorize::{AuthorizationCancelled, ConfirmFn};
use super::plan::ExecutionPlan;
use crate::process::reexec::{ChildStdio, PlanExecMode, PlanSignalPolicy, spawn_plan_helper};
use crate::process::{ProcessState, WaitPidObservation};
use crate::shell::expansion_host::ExpansionHost;
use anyhow::{Context as _, Result};
use dsh_types::Context;
use std::future::Future;
use std::os::fd::AsRawFd as _;
use std::pin::Pin;

pub use super::process_substitution::{
    ExecutionResources, ProcessSubstitution, ProcessSubstitutionHelper,
    ProcessSubstitutionRegistry, ProducerHandle, ProducerRegistry, reap_producers_blocking,
    start_process_substitution,
};

/// Snapshot the shell state one helper needs. The snapshot is authoritative;
/// per-job gating of the *outer* line already happened before this call.
fn helper_snapshot(
    shell: &impl ExpansionHost,
) -> crate::environment::child_snapshot::ChildShellSnapshot {
    crate::environment::child_snapshot::ChildShellSnapshot::capture(
        &shell.expansion_environment().read(),
    )
}

/// Captured `$(...)` output plus the helper's actual shell exit code.
///
/// Both travel together: the caller needs the stdout bytes for field
/// expansion *and* the status for no-command simple-command semantics
/// (`$(false)` is status 1, not status 0 with empty output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedSubstitution {
    /// Raw helper stdout; the caller trims/splits per word context.
    pub stdout: String,
    /// Helper's shell exit code, via [`ProcessState::shell_exit_code`].
    pub exit_code: i32,
}

/// A captured word must survive both UTF-8 decoding and conversion to argv.
/// Relay these failures through synchronous helpers so a caller cannot use
/// an empty or partially written filename in place of the failed expansion.
#[derive(Debug, Clone, Copy)]
pub(crate) enum InvalidSubstitutionOutput {
    NonUtf8,
    Nul,
}

impl InvalidSubstitutionOutput {
    pub(crate) fn verdict(self) -> u8 {
        match self {
            Self::NonUtf8 => b'U',
            Self::Nul => b'N',
        }
    }

    fn from_verdict(byte: u8) -> Option<Self> {
        match byte {
            b'U' => Some(Self::NonUtf8),
            b'N' => Some(Self::Nul),
            _ => None,
        }
    }
}

impl std::fmt::Display for InvalidSubstitutionOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NonUtf8 => "command substitution output contains invalid UTF-8",
            Self::Nul => "command substitution output contains a NUL byte",
        })
    }
}

impl std::error::Error for InvalidSubstitutionOutput {}

/// Run a command-substitution body in a helper and capture its stdout.
///
/// Returns the raw output plus the helper's actual shell exit code; the
/// caller trims trailing newlines per word context. Parent shell state
/// (cwd, variables, aliases, ...) is never touched — isolation comes from
/// the process boundary, not save/restore.
///
/// A nested denial inside the helper aborts the whole chain with
/// `AuthorizationCancelled` (reported on the status fd), exactly as if the
/// body had run in-process: the outer command never runs on empty output.
pub fn capture_subshell_plan_stdout<'a>(
    shell: &'a mut impl ExpansionHost,
    parent_ctx: &'a Context,
    plan: &'a ExecutionPlan,
    mode: PlanExecMode,
    _confirm: ConfirmFn,
) -> Pin<Box<dyn Future<Output = Result<CapturedSubstitution>> + 'a>> {
    run_subshell(shell, parent_ctx, plan, mode, true)
}

/// A standalone group inherits stdout directly. In particular, its output
/// is never decoded, split into fields or looked up as a command name.
pub(super) async fn run_group(
    shell: &mut impl ExpansionHost,
    ctx: &Context,
    plan: &ExecutionPlan,
) -> Result<i32> {
    Ok(
        run_subshell(shell, ctx, plan, PlanExecMode::Subshell, false)
            .await?
            .exit_code,
    )
}

fn run_subshell<'a>(
    shell: &'a mut impl ExpansionHost,
    parent_ctx: &'a Context,
    plan: &'a ExecutionPlan,
    mode: PlanExecMode,
    capture: bool,
) -> Pin<Box<dyn Future<Output = Result<CapturedSubstitution>> + 'a>> {
    Box::pin(async move {
        // The helper may interact with the terminal (`helper_confirm` reads
        // `/dev/tty`, nested bodies can run interactive commands), so run it
        // with raw mode paused, as the pre-re-exec engine did around its
        // substitution reads. No-op when raw mode is off (non-interactive
        // runs, unit tests, helpers running nested substitutions); nothing
        // in this function prompts, so pausing cannot swallow a dialog.
        let _raw_pause = crate::repl::terminal_state::RawModePause::new();
        let pipe = capture
            .then(crate::process::io::cloexec_pipe)
            .transpose()
            .context("failed to create substitution pipe")?;
        let (status_read, status_write) =
            crate::process::io::cloexec_pipe().context("failed to create status pipe")?;

        let snapshot = helper_snapshot(shell);
        // The substitution helper joins the shell's group so terminal
        // signals reach it together with the parent.
        let producer = spawn_plan_helper(
            &snapshot,
            plan,
            mode,
            PlanSignalPolicy::Normal,
            ChildStdio {
                stdin: parent_ctx.infile,
                stdout: pipe
                    .as_ref()
                    .map_or(parent_ctx.outfile, |(_, write)| write.as_raw_fd()),
                stderr: parent_ctx.errfile,
            },
            shell.runtime().pgid,
            Some(status_write.as_raw_fd()),
        )?;
        // The helper owns the write ends now (dup'd to its stdout/status
        // fd); closing ours lets the readers see EOF when the helper exits.
        drop(status_write);

        // Even without a capture pipe the verdict read may wait for the
        // entire group. Keep both blocking reads off the async executor.
        let (output, verdict) = tokio::task::spawn_blocking(move || {
            use std::io::Read as _;
            let mut buf = Vec::new();
            if let Some((read_end, write_end)) = pipe {
                drop(write_end);
                std::fs::File::from(read_end).read_to_end(&mut buf)?;
            }
            let mut verdict = [0u8; 1];
            let mut file = std::fs::File::from(status_read);
            let _ = file.read_exact(&mut verdict);
            Ok::<_, std::io::Error>((buf, verdict[0]))
        })
        .await
        .context("command substitution reader failed")?
        .context("failed to read command substitution output")?;

        // Preserve typed failures across nested helpers. The child has
        // already printed the specific diagnostic for a batch error.
        let waited = crate::process::wait_pid_job(producer, false);
        if verdict == b'D' {
            return Err(anyhow::anyhow!(AuthorizationCancelled));
        }
        if verdict == b'B' {
            return Err(
                super::BatchInputError("stopping batch after subshell error".into()).into(),
            );
        }
        if verdict == b'E' {
            anyhow::bail!("isolated substitution helper failed");
        }

        // Reap the (already-exited) helper synchronously and read its real
        // shell exit code: a finite producer is gone by EOF, so this does
        // not block; signal deaths surface as 128+signal through the shared
        // wait mapping. Only `Completed` yields a status — `NoChild`
        // (ECHILD) is wait ownership, not an exit code, and every other
        // observation is an infrastructure error, never a synthesized status.
        let exit_code = match waited {
            Ok(WaitPidObservation::State(_, state @ ProcessState::Completed(_, _))) => state
                .shell_exit_code()
                .context("completed substitution helper has no exit code")?,
            Ok(WaitPidObservation::NoChild) => {
                anyhow::bail!("substitution helper status unavailable (ECHILD)")
            }
            Ok(WaitPidObservation::StillAlive) => {
                anyhow::bail!("substitution helper still alive after EOF")
            }
            Ok(WaitPidObservation::State(_, state)) => {
                anyhow::bail!("substitution helper in unexpected state: {state:?}")
            }
            Err(nix::errno::Errno::EINTR) => {
                // A signal interrupted the blocking wait; the helper already
                // closed its pipes, so one more wait observes its exit.
                match crate::process::wait_pid_job(producer, false) {
                    Ok(WaitPidObservation::State(_, state @ ProcessState::Completed(_, _))) => {
                        state
                            .shell_exit_code()
                            .context("completed substitution helper has no exit code")?
                    }
                    Ok(WaitPidObservation::NoChild) => {
                        anyhow::bail!("substitution helper status unavailable (ECHILD)")
                    }
                    Ok(other) => {
                        anyhow::bail!("substitution helper wait retry failed: {other:?}")
                    }
                    Err(retry_err) => {
                        anyhow::bail!("substitution helper wait failed: {retry_err}")
                    }
                }
            }
            Err(err) => {
                anyhow::bail!("substitution helper wait failed: {err}")
            }
        };

        if let Some(err) = InvalidSubstitutionOutput::from_verdict(verdict) {
            return Err(err.into());
        }
        // Validate only after draining and reaping the helper. A standalone
        // group inherited its stdout directly and leaves this buffer empty.
        let stdout = String::from_utf8(output).map_err(|_| InvalidSubstitutionOutput::NonUtf8)?;
        if stdout.contains('\0') {
            return Err(InvalidSubstitutionOutput::Nul.into());
        }
        Ok(CapturedSubstitution { stdout, exit_code })
    })
}
