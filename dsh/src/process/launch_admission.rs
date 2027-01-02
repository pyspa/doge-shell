//! Job-owned admission: all stage PIDs and signal defaults precede terminal handoff.
use super::{Job, io::cloexec_pipe};
use anyhow::{Context, Result};
use nix::unistd::Pid;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};

// External stages wait for the parent to finish setpgid before resetting
// signals and announcing readiness. Only the later F permits execution.
pub(super) const GROUP_READY: u8 = b'G';

fn send_gate_token(gate: &OwnedFd, pid: Pid, token: u8) -> Result<()> {
    loop {
        match nix::unistd::write(gate, &[token]) {
            Err(nix::errno::Errno::EINTR) => continue,
            // A child that exited during setup retains its real wait status.
            Ok(1) | Err(nix::errno::Errno::EPIPE) => return Ok(()),
            result => anyhow::bail!("write launch gate for {pid}: {result:?}"),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct LaunchAdmission {
    stages: Vec<AdmittedStage>,
    stop_requested: bool,
    released: bool,
    // Foreground intent alone is insufficient after a stopped launch returns
    // to the prompt. Only an active foreground wait may hand off the terminal.
    pub(crate) foreground_wait_active: bool,
}
#[derive(Debug)]
struct AdmittedStage {
    pid: Pid,
    gate: Option<OwnedFd>,
    ready: OwnedFd,
    acknowledged: bool,
    completed: bool,
    helper: bool,
}

pub(crate) struct StageAdmission {
    pub gate_read: OwnedFd,
    pub gate_write: OwnedFd,
    pub ready_read: OwnedFd,
    pub ready_write: OwnedFd,
    helper: bool,
}
impl StageAdmission {
    pub fn new() -> Result<Self> {
        let (gate_read, gate_write) = cloexec_pipe()?;
        let (ready_read, ready_write) = cloexec_pipe()?;
        let flags = nix::fcntl::fcntl(&ready_read, nix::fcntl::FcntlArg::F_GETFL)?;
        nix::fcntl::fcntl(
            &ready_read,
            nix::fcntl::FcntlArg::F_SETFL(
                nix::fcntl::OFlag::from_bits_truncate(flags) | nix::fcntl::OFlag::O_NONBLOCK,
            ),
        )?;
        Ok(Self {
            gate_read,
            gate_write,
            ready_read,
            ready_write,
            helper: false,
        })
    }
    pub fn for_helper() -> Result<Self> {
        let mut stage = Self::new()?;
        stage.helper = true;
        Ok(stage)
    }
    pub fn raw(&self) -> [RawFd; 4] {
        [
            self.gate_read.as_raw_fd(),
            self.gate_write.as_raw_fd(),
            self.ready_read.as_raw_fd(),
            self.ready_write.as_raw_fd(),
        ]
    }
}
impl LaunchAdmission {
    pub fn admit(&mut self, pid: Pid, stage: StageAdmission) {
        self.stages.push(AdmittedStage {
            pid,
            gate: Some(stage.gate_write),
            ready: stage.ready_read,
            acknowledged: false,
            completed: false,
            helper: stage.helper,
        });
    }

    pub(super) fn confirm_external_group(&self, pid: Pid) -> Result<()> {
        let gate = self
            .stages
            .last()
            .filter(|stage| stage.pid == pid && !stage.helper)
            .and_then(|stage| stage.gate.as_ref())
            .context("missing external stage launch gate")?;
        send_gate_token(gate, pid, GROUP_READY)
    }
}
impl Job {
    pub(crate) fn has_unreleased_admission(&self) -> bool {
        self.launch_admission
            .as_ref()
            .is_some_and(|admission| !admission.released)
    }

    /// Ready acknowledgements precede release. Startup ends only on external
    /// exec-report resolution or a helper's consumed-token acknowledgement.
    /// A stopped startup PID propagates a real stop; ordinary post-startup
    /// partial stops retain the usual canonical wait semantics.
    pub(crate) fn progress_launch_admission(&mut self) -> Result<()> {
        let Some(mut admission) = self.launch_admission.take() else {
            return Ok(());
        };
        let result = (|| -> Result<bool> {
            if self.is_process_tree_completed() {
                return Ok(true);
            }
            for stage in &mut admission.stages {
                if !stage.helper {
                    stage.completed = !self
                        .exec_reports
                        .iter()
                        .any(|report| report.pid == Some(stage.pid));
                }
                if stage.completed {
                    stage.acknowledged = true;
                    continue;
                }
                loop {
                    let mut byte = 0u8;
                    let count = unsafe {
                        libc::read(stage.ready.as_raw_fd(), (&mut byte as *mut u8).cast(), 1)
                    };
                    if count == 1 {
                        if !stage.acknowledged && byte == b'R' {
                            stage.acknowledged = true;
                        } else if stage.helper && admission.released && byte == b'C' {
                            stage.completed = true;
                        } else {
                            anyhow::bail!("invalid launch readiness");
                        }
                        if !stage.helper || stage.completed {
                            break;
                        }
                        continue;
                    }
                    // EOF before acknowledgement means setup failed, never
                    // synthetic completion. Canonical wait still owns status.
                    if count == 0 {
                        stage.acknowledged = true;
                        if stage.helper {
                            stage.completed = true;
                        }
                        break;
                    }
                    let error = std::io::Error::last_os_error();
                    match error.kind() {
                        std::io::ErrorKind::Interrupted => continue,
                        std::io::ErrorKind::WouldBlock => break,
                        _ => return Err(error).context("read launch readiness"),
                    }
                }
            }
            let stopped_startup = admission.stages.iter().any(|stage| {
                if stage.completed {
                    return false;
                }
                let mut node = self.process.as_deref();
                while let Some(process) = node {
                    if process.get_pid() == Some(stage.pid) {
                        return matches!(process.get_state(), super::ProcessState::Stopped(..));
                    }
                    node = process.next_process();
                }
                false
            });
            if (!admission.released && self.has_stopped_process()) || stopped_startup {
                if !admission.stop_requested {
                    self.signal(nix::sys::signal::Signal::SIGSTOP)?;
                    #[cfg(test)]
                    super::foreground_handoff_tests::record_startup_stop();
                    admission.stop_requested = true;
                }
                return Ok(false);
            }
            if !self.has_stopped_process() {
                admission.stop_requested = false;
            }
            if admission.released {
                #[cfg(test)]
                super::foreground_handoff_tests::observe_released_pipeline(self);
                return Ok(admission.stages.iter().all(|stage| stage.completed));
            }
            if admission.stages.iter().any(|stage| !stage.acknowledged) {
                return Ok(false);
            }
            #[cfg(test)]
            super::foreground_handoff_tests::admission_ready_checkpoint();
            if self.foreground
                && admission.foreground_wait_active
                && super::job_wait::can_handoff_terminal()
            {
                #[cfg(test)]
                if super::foreground_handoff_tests::reject_handoff() {
                    return Ok(true);
                }
                let pgid = self.pgid.context("admitted job missing group")?;
                if let Err(error) = nix::unistd::tcsetpgrp(
                    unsafe { BorrowedFd::borrow_raw(crate::shell::SHELL_TERMINAL) },
                    pgid,
                ) {
                    tracing::debug!("launch terminal handoff failed: {error}");
                    return Ok(true); // EOF cancels children, canonical wait retains status.
                }
            }
            for stage in &mut admission.stages {
                if let Some(gate) = stage.gate.take() {
                    send_gate_token(&gate, stage.pid, b'F')?;
                }
            }
            admission.released = true;
            Ok(false)
        })();
        if matches!(result, Ok(false)) {
            self.launch_admission = Some(admission);
        }
        result.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::LaunchAdmission;
    use crate::process::fork::{ForkLaunchOptions, fork_process_admitted};
    use crate::process::preexec_full_proxy_tests::OwnedJob;
    use crate::process::{Job, JobProcess, Process, ProcessState};
    use crate::{environment::Environment, shell::Shell};
    use std::time::{Duration, Instant};

    #[test]
    fn external_stage_requires_confirmed_group_before_exec() {
        // A premature release or an untrue group confirmation must fail
        // before readiness. Only the parent can establish the job group.
        for (tokens, group_child, expected) in [
            (&b"F"[..], false, 1),
            (b"F", true, 1),
            (b"GF", false, 1),
            (b"GF", true, 42),
        ] {
            let mut shell = Shell::new(Environment::new());
            let mut ctx = dsh_types::Context::new_safe(shell.pid, shell.pgid, true);
            ctx.interactive = true;
            ctx.foreground = true;
            let mut owner = OwnedJob(Job::new("sh".into(), shell.pgid));
            let mut process = Process::new(
                "/bin/sh".into(),
                vec!["sh".into(), "-c".into(), "exit 42".into()],
            );
            let mut admission = LaunchAdmission::default();
            let (pid, _, _, _report) = fork_process_admitted(
                &ctx,
                None,
                &mut process,
                &mut shell,
                None,
                None,
                ForkLaunchOptions {
                    pipeline_read: None,
                    admission: Some(&mut admission),
                },
            )
            .unwrap();
            process.pid = Some(pid);
            owner.0.pid = Some(pid);
            owner.0.set_process(JobProcess::Command(process));
            if group_child {
                nix::unistd::setpgid(pid, pid).unwrap();
            }
            let mut stage = admission.stages.pop().unwrap();
            let gate = stage.gate.take().unwrap();
            assert_eq!(nix::unistd::write(&gate, tokens).unwrap(), tokens.len());
            drop(gate);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !owner.0.is_process_tree_completed() {
                owner.0.update_status();
                assert!(Instant::now() < deadline, "stage did not exit");
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(
                owner.0.process.as_ref().unwrap().get_state(),
                ProcessState::Completed(expected, None)
            );
            let mut ready = [0];
            match nix::unistd::read(&stage.ready, &mut ready) {
                Ok(1) => {
                    assert_eq!(ready, *b"R");
                    assert_eq!(expected, 42);
                }
                Ok(0) | Err(nix::errno::Errno::EAGAIN) => assert_eq!(expected, 1),
                result => panic!("unexpected readiness read: {result:?}"),
            }
        }
    }
}
