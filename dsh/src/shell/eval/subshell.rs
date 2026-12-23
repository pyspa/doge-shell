//! Pipe-capture plumbing `eval_str` builds on for `|>` and `|:`.
//!
//! `execute_with_capture` stays in-process: it never forked, so no boundary
//! work applies to it. `$(...)` capture and `<(...)` producers live in
//! `super::super::substitution`, on the re-exec protocol shared with
//! background builtins (`crate::process::reexec`).
use crate::process::{Job, JobLaunchOutcome, ProcessState};
use crate::shell::Shell;
use anyhow::{Context as _, Result, anyhow};
use dsh_types::Context;
use tracing::debug;

/// Execute a job and capture its stdout and stderr
/// Returns (exit_code, stdout, stderr)
pub async fn execute_with_capture(
    shell: &mut Shell,
    ctx: &Context,
    job: &mut Job,
) -> Result<(i32, String, String)> {
    let (status, stdout, stderr) = capture_bytes(shell, ctx, job, false).await?;
    Ok((
        status,
        String::from_utf8_lossy(&stdout).into_owned(),
        stderr,
    ))
}

pub(super) const INPUT_LIMIT: usize = 8 * 1024 * 1024;

/// Explicit readers require complete UTF-8 and must not parse a truncated prefix.
pub(super) async fn capture_bytes(
    shell: &mut Shell,
    ctx: &Context,
    job: &mut Job,
    explicit_input: bool,
) -> Result<(i32, Vec<u8>, String)> {
    use crate::process::io::cloexec_pipe;
    use libc::STDOUT_FILENO;
    use std::fs::File;
    use std::io::Read;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::thread;

    fn spawn_pipe_reader(
        fd: OwnedFd,
        bounded: bool,
    ) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
        thread::spawn(move || {
            let mut file = File::from(fd);
            let mut buf = Vec::new();
            if bounded {
                // Keep one overflow byte, then drain to EOF so writers can finish.
                file.by_ref()
                    .take(INPUT_LIMIT as u64 + 1)
                    .read_to_end(&mut buf)?;
                std::io::copy(&mut file, &mut std::io::sink())?;
            } else {
                file.read_to_end(&mut buf)?;
            }
            Ok(buf)
        })
    }

    fn join_pipe_reader(
        handle: thread::JoinHandle<std::io::Result<Vec<u8>>>,
        name: &str,
    ) -> Result<Vec<u8>> {
        handle
            .join()
            .map_err(|_| anyhow!("{} reader thread panicked", name))?
            .with_context(|| format!("Failed to read {} capture stream", name))
    }

    let (stdout_read, stdout_write) =
        cloexec_pipe().context("failed to create stdout capture pipe")?;
    // Explicit readers leave stderr connected to the caller. All other
    // captures still drain both streams concurrently.
    let stderr_pipe = if explicit_input {
        None
    } else {
        Some(cloexec_pipe().context("failed to create stderr capture pipe")?)
    };
    let stdout_reader = spawn_pipe_reader(stdout_read, explicit_input);

    let mut capture_ctx = ctx.clone();
    capture_ctx.outfile = STDOUT_FILENO;
    let (stderr_reader, stderr_write) = stderr_pipe
        .map(|(read, write)| {
            capture_ctx.errfile = write.as_raw_fd();
            (spawn_pipe_reader(read, false), write)
        })
        .unzip();
    capture_ctx.captured_out = Some(stdout_write.as_raw_fd());
    capture_ctx.pid = None;
    capture_ctx.pgid = None;
    capture_ctx.process_count = 0;
    capture_ctx.foreground = true;

    let original_disable_pty = job.disable_pty;
    let original_foreground = job.foreground;
    job.disable_pty = true;
    job.foreground = true;

    let launch_result = job.launch(&mut capture_ctx, shell).await;

    job.disable_pty = original_disable_pty;
    job.foreground = original_foreground;

    // A stopped child still holds the capture pipe's write end, so joining
    // readers before terminating would hang on EOF. Peek first and abort
    // fail-closed: terminate the canonical owned tree/group, reap boundedly
    // (canonical PIDs only, never `waitpid(-1)`), then fall through to the
    // normal close/join so reader threads always finish and no stopped
    // orphan remains. `Running` from a foreground capture is the same
    // cleanup followed by a loud infrastructure error.
    let needs_abort = matches!(
        launch_result,
        Ok(JobLaunchOutcome::Process(ProcessState::Stopped(_, _)))
            | Ok(JobLaunchOutcome::Process(ProcessState::Running))
    );
    if needs_abort {
        let _ = job.signal(nix::sys::signal::Signal::SIGKILL);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            job.update_status();
            if job.is_process_tree_completed() {
                break;
            }
            if std::time::Instant::now() >= deadline {
                debug!(
                    "execute_with_capture: abort reap timed out for '{}'",
                    job.cmd
                );
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    // A redirection setup failure is an ordinary command failure: route the
    // diagnostic through the capture stderr (never a hard-coded process
    // stderr, which would bypass `|>` / `|:`), then fall through to the
    // normal reader join so the caller sees `(1, stdout, stderr)`.
    if let Ok(JobLaunchOutcome::CommandFailed(failure)) = &launch_result {
        failure.report(&capture_ctx);
    }

    // Ensure writer ends are closed in parent so reader threads can finish.
    drop(stdout_write);
    drop(stderr_write);

    let stdout = join_pipe_reader(stdout_reader, "stdout")?;
    let stderr = stderr_reader
        .map(|reader| join_pipe_reader(reader, "stderr"))
        .transpose()?
        .unwrap_or_default();
    let stderr = String::from_utf8_lossy(&stderr).into_owned();

    let state = match launch_result? {
        JobLaunchOutcome::Process(state) => state,
        JobLaunchOutcome::CommandFailed(failure) => {
            debug!(
                "Capture complete with command failure: exit={}",
                failure.exit_code
            );
            return Ok((failure.exit_code, stdout, stderr));
        }
    };
    let exit_code = match state {
        ProcessState::Completed(_, _) => crate::shell::job::completed_job_status(ctx, job, state)?,
        ProcessState::Stopped(_, _) => 130,
        ProcessState::Running => {
            anyhow::bail!(
                "foreground capture returned with active job {} ('{}')",
                job.job_id,
                job.cmd
            );
        }
    };

    debug!(
        "Capture complete: exit={}, stdout={} bytes, stderr={} bytes",
        exit_code,
        stdout.len(),
        stderr.len()
    );

    Ok((exit_code, stdout, stderr))
}
