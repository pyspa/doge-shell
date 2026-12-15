//! Non-consuming timestamps for asynchronous jobs. The canonical finalizer
//! alone decides whether the process tree completed and what status to use.

use nix::unistd::Pid;
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};
use tokio::signal::unix::{SignalKind, signal};

#[derive(Debug)]
pub(crate) struct Launch {
    pub cwd: String,
    pub finished: Arc<OnceLock<Instant>>,
    observer: Option<tokio::task::JoinHandle<()>>,
}

impl Launch {
    pub fn new(pid: Pid) -> Self {
        let finished = Arc::new(OnceLock::new());
        let stamp = finished.clone();
        let observer = tokio::runtime::Handle::try_current()
            .ok()
            .and_then(|runtime| {
                let mut events = signal(SignalKind::child()).ok()?;
                Some(runtime.spawn(async move {
                    // Subscribe before probing: a short-lived helper may have
                    // already exited. Never consume status or infer it from ECHILD.
                    loop {
                        // SAFETY: initialized siginfo_t is writable for this call.
                        // WNOWAIT leaves the exact child's status for the job tree.
                        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                        let rc = unsafe {
                            libc::waitid(
                                libc::P_PID,
                                pid.as_raw() as libc::id_t,
                                &mut info,
                                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                            )
                        };
                        if rc != 0 {
                            if std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                            {
                                continue;
                            }
                            return;
                        }
                        if info.si_signo == libc::SIGCHLD {
                            let _ = stamp.set(Instant::now());
                            return;
                        }
                        if events.recv().await.is_none() {
                            return;
                        }
                    }
                }))
            });
        Self {
            cwd: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            finished,
            observer,
        }
    }
}

impl Drop for Launch {
    fn drop(&mut self) {
        if let Some(observer) = self.observer.take() {
            observer.abort();
        }
    }
}
