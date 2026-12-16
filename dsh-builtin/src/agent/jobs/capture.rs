//! Own each pipe through EOF or a bounded shutdown, including failed launches.
use super::*;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use std::io::{self, ErrorKind};
use std::os::fd::AsFd;
use std::thread::{self, JoinHandle};

pub(super) type Task = Box<dyn FnOnce() + Send>;
pub(super) type Spawn<'a> = dyn FnMut(u32, &'static str, Task) -> io::Result<JoinHandle<()>> + 'a;

pub(super) fn spawn(_: u32, name: &'static str, task: Task) -> io::Result<JoinHandle<()>> {
    thread::Builder::new().name(name.into()).spawn(task)
}

/// The worker closure is dropped on spawn failure, so it must own cleanup
/// until the worker actually starts.
pub(super) struct PendingChild(pub Option<std::process::Child>);
impl PendingChild {
    pub fn take(mut self) -> std::process::Child {
        self.0.take().expect("pending child")
    }
}
impl Drop for PendingChild {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(child.id() as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(super) struct Reader {
    pub output: Arc<Mutex<Output>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Reader {
    pub fn start(
        mut pipe: impl Read + AsFd + Send + 'static,
        pid: u32,
        name: &'static str,
        spawn: &mut Spawn<'_>,
    ) -> Result<Self> {
        let flags = OFlag::from_bits_truncate(fcntl(&pipe, FcntlArg::F_GETFL)?);
        fcntl(&pipe, FcntlArg::F_SETFL(flags | OFlag::O_NONBLOCK))?;
        let output = Arc::new(Mutex::new(Output::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let dest = output.clone();
        let stopped = stop.clone();
        let handle = spawn(
            pid,
            name,
            Box::new(move || {
                let mut buf = [0; 8192];
                while !stopped.load(Ordering::Acquire) {
                    match pipe.read(&mut buf) {
                        Ok(0) => {
                            dest.lock().eof = true;
                            break;
                        }
                        Ok(n) => dest.lock().push(&buf[..n]),
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            thread::park_timeout(Duration::from_millis(10))
                        }
                        Err(_) => break,
                    }
                }
            }),
        )?;
        Ok(Self {
            output,
            stop,
            handle: Some(handle),
        })
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            if handle.join().is_err() {
                self.output.lock().eof = false;
            }
        }
    }
}

pub(super) fn finish(readers: [Reader; 2], deadline: Instant) {
    while readers
        .iter()
        .any(|r| r.handle.as_ref().is_some_and(|h| !h.is_finished()))
    {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
    // Drop stops even a continuously readable pipe and joins both workers
    // before the caller can publish the terminal state.
    drop(readers);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn stability_read_error_is_not_eof() {
        let dir = tempfile::tempdir().unwrap();
        let reader = Reader::start(
            std::fs::File::open(dir.path()).unwrap(),
            0,
            "error",
            &mut spawn,
        )
        .unwrap();
        let output = reader.output.clone();
        let (pipe, writer) = io::pipe().unwrap();
        drop(writer);
        let peer = Reader::start(pipe, 0, "peer", &mut spawn).unwrap();
        let done = peer.output.clone();
        finish([reader, peer], Instant::now() + Duration::from_secs(2));
        assert!(!output.lock().eof);
        assert!(done.lock().eof);
    }

    #[test]
    fn stability_deadline_keeps_tail_and_closes_pipe() {
        let (r, mut w) = io::pipe().unwrap();
        let (peer, mut writer) = io::pipe().unwrap();
        w.write_all(b"tail").unwrap();
        writer.write_all(b"normal").unwrap();
        drop(writer);
        let open = Reader::start(r, 0, "open", &mut spawn).unwrap();
        let closed = Reader::start(peer, 0, "closed", &mut spawn).unwrap();
        let output = open.output.clone();
        let done = closed.output.clone();
        let deadline = Instant::now() + Duration::from_secs(2);
        while output.lock().total < 4 || !done.lock().eof {
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        finish([open, closed], Instant::now());
        assert_eq!(output.lock().bytes, b"tail");
        assert!(!output.lock().eof);
        assert_eq!(done.lock().bytes, b"normal");
        assert!(done.lock().eof);
        let mut jobs = AgentJobs::default();
        jobs.jobs.insert(
            "cut".into(),
            Job {
                state: Arc::new(Mutex::new(json!({"status":"exited"}))),
                cancel: Arc::new(AtomicBool::new(false)),
                stdout: output,
                stderr: done,
                worker: None,
                seq: 0,
            },
        );
        let snapshot = jobs.snapshot("cut", 0, 4096).unwrap();
        assert_eq!(snapshot["stdout"], "tail");
        assert_eq!(snapshot["stdout_complete"], false);
        assert_eq!(snapshot["stderr_complete"], true);
        assert_eq!(w.write(b"x").unwrap_err().kind(), ErrorKind::BrokenPipe);
    }
}
