//! Foreground continuation on a scratch controlling PTY, never the user's tty.
mod common;

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, getpgid, getsid};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct Session {
    child: Child,
    master: File,
    root: TempDir,
    output: Vec<u8>,
    groups: Vec<Pid>,
    fixtures: Vec<(Pid, Pid, Pid)>,
}

impl Session {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let pty = openpty(
            Some(&Winsize {
                ws_row: 40,
                ws_col: 120,
                ws_xpixel: 0,
                ws_ypixel: 0,
            }),
            None,
        )
        .unwrap();
        let master = File::from(pty.master);
        let slave = File::from(pty.slave);
        // Only stdio should survive exec. In particular the shell must not
        // keep the test driver's end of its own PTY open.
        for fd in [&master, &slave] {
            fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).unwrap();
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_dogesh"));
        cmd.current_dir(root.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .envs(common::process::contract_env(&root))
            .env("TERM", "xterm")
            .env("SAFETY_LEVEL", "loose")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as libc::c_ulong, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
            let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            assert!(flags >= 0);
            assert!(libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0);
        }
        let child = cmd.spawn().unwrap();
        let mut session = Self {
            child,
            master,
            root,
            output: vec![],
            groups: vec![],
            fixtures: vec![],
        };
        session.until(|s| s.contains(0, b"\x1b]133;B"));
        session
    }

    fn write_fixture(&self, name: &str, body: &str) {
        fs::write(self.root.path().join(name), body).unwrap();
    }

    fn contains(&self, from: usize, bytes: &[u8]) -> bool {
        self.output[from..].windows(bytes.len()).any(|w| w == bytes)
    }

    fn read_output(&mut self, timeout: Duration) {
        let mut fd = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Return to the deadline check between reads, including when the
        // editor is continuously redrawing in response to a burst of keys.
        unsafe {
            libc::poll(&mut fd, 1, timeout.as_millis().min(20) as i32);
        }
        let mut buf = [0; 8192];
        for _ in 0..32 {
            match self.master.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => self.output.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }

    fn pump(&mut self, timeout: Duration) {
        self.read_output(timeout);
        // Each PID comes from an isolated fixture. FullProxy deliberately
        // creates its own session; that fixture also records its shell parent.
        let shell = Pid::from_raw(self.child.id() as i32);
        for name in ["left.pid", "right.pid", "child.pid", "producer.pid"] {
            if let Ok(text) = fs::read_to_string(self.root.path().join(name))
                && let Ok(raw) = text.trim().parse::<i32>()
            {
                let pid = Pid::from_raw(raw);
                if let (Ok(group), Ok(session)) = (getpgid(Some(pid)), getsid(Some(pid))) {
                    let full_proxy = name == "child.pid"
                        && session == pid
                        && group == pid
                        && fs::read_to_string(self.root.path().join("child.parent"))
                            .ok()
                            .and_then(|p| p.trim().parse::<i32>().ok())
                            == Some(shell.as_raw());
                    if group.as_raw() > 0 && group != shell && (session == shell || full_proxy) {
                        if !self.groups.contains(&group) {
                            self.groups.push(group);
                        }
                        let fixture = (pid, session, group);
                        if !self.fixtures.contains(&fixture) {
                            self.fixtures.push(fixture);
                        }
                    }
                }
            }
        }
    }

    fn until(&mut self, predicate: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !predicate(self) && Instant::now() < end {
            self.pump(Duration::from_millis(20));
        }
        assert!(
            predicate(self),
            "PTY deadline: {}\nSpawn diagnostics: {}",
            String::from_utf8_lossy(&self.output),
            fs::read_to_string(self.root.path().join("state/dogesh/debug.log")).unwrap_or_default()
        );
    }

    /// Wait for the edit to be visible before sending the next Tab or Enter.
    fn complete(&mut self, input: &str, expected: &str) {
        let offset = self.output.len();
        self.master.write_all(input.as_bytes()).unwrap();
        self.master.write_all(b"\t").unwrap();
        self.until(|s| {
            let output = String::from_utf8_lossy(&s.output[offset..]);
            dsh_types::ansi::strip_ansi(&output).contains(expected)
        });
    }

    fn send(&mut self, command: &str) -> usize {
        let offset = self.output.len();
        self.master.write_all(command.as_bytes()).unwrap();
        self.master.write_all(b"\r").unwrap();
        offset
    }

    fn stopped(&mut self, command: &str) {
        let offset = self.send(command);
        self.until(|s| s.contains(offset, b"Stopped") && s.contains(offset, b"\x1b]133;B"));
    }

    fn finished(&mut self, offset: usize, status: i32) {
        let marker = format!("\x1b]133;D;{status}");
        self.until(|s| s.contains(offset, marker.as_bytes()) && s.contains(offset, b"\x1b]133;B"));
        // Auxiliary substitution helpers can still be draining after the
        // foreground tree completed. Keep their live ownership for cleanup.
        self.fixtures.retain(|(pid, session, group)| {
            getsid(Some(*pid)) == Ok(*session) && getpgid(Some(*pid)) == Ok(*group)
        });
    }

    // Keep draining the PTY while the shell finishes its final redraw and
    // closes the slave. A blocking wait here also holds the suite's mutex.
    fn reap(&mut self) -> std::io::Result<std::process::ExitStatus> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.read_output(Duration::from_millis(10));
        }
    }

    fn exit_shell(mut self) {
        self.send("exit");
        let status = self.reap().expect("interactive shell exit");
        assert!(status.success(), "shell exit: {status}");
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // These groups were discovered solely from this session's fixture PID files.
        for (pid, session, group) in &self.fixtures {
            if getsid(Some(*pid)) == Ok(*session) && getpgid(Some(*pid)) == Ok(*group) {
                let _ = killpg(*group, Signal::SIGKILL);
            }
        }
        // try_wait remembers the status after exit_shell has reaped the child.
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        if killpg(Pid::from_raw(self.child.id() as i32), Signal::SIGKILL).is_err() {
            let _ = self.child.kill();
        }
        if let Err(err) = self.reap()
            && !std::thread::panicking()
        {
            panic!("failed to reap PTY shell: {err}");
        }
    }
}

#[test]
fn failed_exec_reports_126_and_returns_to_interactive_prompt() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture("denied", "#!/bin/sh\necho SHOULD-NOT-RUN\n");
    std::fs::set_permissions(
        s.root.path().join("denied"),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )
    .unwrap();
    let denied = s.send("./denied");
    s.finished(denied, 126);
    let captured = s.send("x=$(./denied); echo CAPTURE:$?");
    s.finished(captured, 0);
    assert!(s.contains(captured, b"CAPTURE:126"));
    let recovered = s.send("echo exec-prompt-ready");
    s.finished(recovered, 0);
}

#[test]
fn denied_path_candidate_displays_diagnostic_on_interactive_terminal() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    fs::create_dir(s.root.path().join("bin")).unwrap();
    s.write_fixture("bin/doge-path-denied-xyz", "blocked");
    fs::set_permissions(
        s.root.path().join("bin/doge-path-denied-xyz"),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )
    .unwrap();
    let setup = s.send("PATH=bin:$PATH");
    s.finished(setup, 0);
    for _ in 0..8 {
        let denied = s.send("doge-path-denied-xyz");
        s.finished(denied, 126);
        s.until(|s| s.contains(denied, b"Permission denied"));
        assert!(!s.contains(denied, b"command not found"));
    }
    let recovered = s.send("echo path-prompt-ready");
    s.finished(recovered, 0);
}

#[test]
fn failed_cd_preserves_cd_minus_target_on_interactive_terminal() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    fs::create_dir(s.root.path().join("a")).unwrap();
    fs::create_dir(s.root.path().join("b")).unwrap();
    s.write_fixture("a/tag", "A-TARGET\n");
    s.write_fixture("b/tag", "B-TARGET\n");
    s.write_fixture("b/notdir", "file");
    let a = s.root.path().join("a");
    let b = s.root.path().join("b");
    let missing = s.root.path().join("missing");
    for target in [format!("\"{}\"", missing.display()), "notdir".into()] {
        let first = s.send(&format!("cd \"{}\"", a.display()));
        s.finished(first, 0);
        let second = s.send(&format!("cd \"{}\"", b.display()));
        s.finished(second, 0);
        let failed = s.send(&format!("cd {target}"));
        s.finished(failed, 1);
        let back = s.send("cd - > /dev/null");
        s.finished(back, 0);
        let inspect = s.send("cat tag");
        s.finished(inspect, 0);
        s.until(|s| s.contains(inspect, b"A-TARGET"));
        assert!(!s.contains(inspect, b"B-TARGET"));
    }
}

#[test]
fn denied_path_candidate_reports_126_and_returns_to_interactive_prompt() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    fs::create_dir(s.root.path().join("bin")).unwrap();
    s.write_fixture("bin/doge-path-denied-xyz", "blocked");
    fs::set_permissions(
        s.root.path().join("bin/doge-path-denied-xyz"),
        std::os::unix::fs::PermissionsExt::from_mode(0o644),
    )
    .unwrap();
    let setup = s.send("PATH=bin:$PATH");
    s.finished(setup, 0);
    // Keep terminal status/prompt coverage separate from diagnostic transport.
    // Unredirected diagnostics were missing on macOS CI; investigating that
    // PTY transport path is separate from PATH resolution here.
    let denied = s.send("doge-path-denied-xyz 2>denied.err");
    s.finished(denied, 126);
    let diagnostic = fs::read_to_string(s.root.path().join("denied.err")).unwrap();
    assert!(diagnostic.contains("Permission denied"));
    assert!(!diagnostic.contains("command not found"));
    let quiet = s.send("doge-path-denied-xyz 2>/dev/null");
    s.finished(quiet, 126);
    assert!(!s.contains(quiet, b"Permission denied"));
    let missing = s.send("doge-path-missing-xyz 2>missing.err");
    s.finished(missing, 127);
    assert!(
        fs::read_to_string(s.root.path().join("missing.err"))
            .unwrap()
            .contains("command not found")
    );
    let success = s.send("true 2>success.err");
    s.finished(success, 0);
    let pipeline = s.send("echo upstream | doge-path-denied-xyz 2>pipeline.err");
    s.finished(pipeline, 126);
    assert!(
        fs::read_to_string(s.root.path().join("pipeline.err"))
            .unwrap()
            .contains("Permission denied")
    );
    let pipefail = s.send("set -o pipefail; doge-path-denied-xyz 2>head.err | true");
    s.finished(pipefail, 126);
    let recovered = s.send("echo path-prompt-ready");
    s.finished(recovered, 0);
    assert!(s.contains(recovered, b"path-prompt-ready"));
}

#[test]
fn redirected_input_and_failure_preserve_interactive_pipeline() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture("input.txt", "PTY-REDIRECT-PAYLOAD\n");
    let copied = s.send("cat < input.txt | cat > copied.txt");
    s.finished(copied, 0);
    assert_eq!(
        fs::read_to_string(s.root.path().join("copied.txt")).unwrap(),
        "PTY-REDIRECT-PAYLOAD\n"
    );
    let failed = s.send("echo unused > copied.txt < missing-input");
    s.finished(failed, 1);
    assert_eq!(fs::read(s.root.path().join("copied.txt")).unwrap(), b"");
    let recovered = s.send("cat < input.txt | cat > recovered.txt");
    s.finished(recovered, 0);
    assert_eq!(
        fs::read_to_string(s.root.path().join("recovered.txt")).unwrap(),
        "PTY-REDIRECT-PAYLOAD\n"
    );
}

// A stop reports an invocation status while retaining an incomplete job.
#[test]
fn foreground_stop_publishes_observed_status_through_resume_and_completion() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let stopped_status = 128 + Signal::SIGSTOP as i32;
    for (prior_command, prior_status, prefix) in
        [("true", 0, ""), ("false", 1, ""), ("false", 1, "false; ")]
    {
        s.write_fixture("stop.sh", "echo $$ > child.pid\necho $PPID > child.parent\nkill -STOP $$\necho ready > ready\nread value\necho \"$value\" > input\nkill -STOP $$\nexit 7\n");
        let prior = s.send(prior_command);
        s.finished(prior, prior_status);
        let first = s.send(&format!("{prefix}sh stop.sh; echo forbidden > after-stop"));
        s.until(|s| s.contains(first, b"Stopped") && s.contains(first, b"\x1b]133;B"));
        assert!(
            s.contains(
                first,
                format!("\x1b]133;D;{stopped_status}\x1b\\").as_bytes()
            ),
            "first stop must publish observed signal status: {}",
            String::from_utf8_lossy(&s.output[first..])
        );
        let status = s.send("echo $? > observed-status");
        s.finished(status, 0);
        assert_eq!(
            fs::read_to_string(s.root.path().join("observed-status"))
                .unwrap()
                .trim(),
            stopped_status.to_string()
        );
        assert!(!s.root.path().join("after-stop").exists());
        let resumed = s.send("fg");
        s.until(|s| s.root.path().join("ready").exists());
        s.send("proxy-input");
        s.until(|s| s.contains(resumed, b"Stopped") && s.contains(resumed, b"\x1b]133;B"));
        s.finished(resumed, stopped_status);
        let status = s.send("echo $? > observed-status");
        s.finished(status, 0);
        assert_eq!(
            fs::read_to_string(s.root.path().join("observed-status"))
                .unwrap()
                .trim(),
            stopped_status.to_string()
        );
        assert_eq!(
            fs::read_to_string(s.root.path().join("input"))
                .unwrap()
                .trim(),
            "proxy-input"
        );
        let completed = s.send("fg");
        s.finished(completed, 7);
        let status = s.send("echo $? > observed-status");
        s.finished(status, 0);
        assert_eq!(
            fs::read_to_string(s.root.path().join("observed-status"))
                .unwrap()
                .trim(),
            "7"
        );
        fs::remove_file(s.root.path().join("ready")).unwrap();
    }
}

#[test]
fn full_proxy_resume_restops_and_restores_input() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture("stop.sh", "echo $$ > child.pid\necho $PPID > child.parent\nkill -STOP $$\necho ready > ready\nread value\necho \"$value\" > input\nkill -STOP $$\nexit 7\n");
    s.stopped("sh stop.sh");
    assert_eq!(
        s.fixtures.len(),
        1,
        "FullProxy fixture must be owned for failure cleanup"
    );
    let first = s.send("fg");
    s.until(|s| s.root.path().join("ready").exists());
    s.send("proxy-input");
    s.until(|s| s.contains(first, b"Stopped") && s.contains(first, b"\x1b]133;B"));
    assert_eq!(
        fs::read_to_string(s.root.path().join("input"))
            .unwrap()
            .trim(),
        "proxy-input"
    );
    let second = s.send("fg");
    s.finished(second, 7);
    let echo = s.send("echo prompt-ready");
    s.finished(echo, 0);
    assert!(s.contains(echo, b"prompt-ready"));
}

#[test]
fn output_only_pipeline_resumes_entire_group_and_waits_for_tail() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture(
        "left.sh",
        "echo $$ > left.pid\nkill -STOP $$\necho payload\nexit 3\n",
    );
    s.write_fixture("right.sh", "echo $$ > right.pid\nkill -STOP $$\nread value\necho \"$value\" > received\nread release < gate\nexit 7\n");
    nix::unistd::mkfifo(
        &s.root.path().join("gate"),
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    s.stopped("sh left.sh < /dev/null | sh right.sh");
    assert_eq!(s.groups.len(), 1, "pipeline must share one owned group");
    let fg = s.send("fg");
    s.until(|s| s.root.path().join("received").exists());
    let left = fs::read_to_string(s.root.path().join("left.pid"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    s.until(|_| getpgid(Some(Pid::from_raw(left))).is_err());
    assert!(
        !s.contains(fg, b"\x1b]133;D;"),
        "fg returned while resumed tail was running"
    );
    use std::os::unix::fs::OpenOptionsExt;
    let end = Instant::now() + Duration::from_secs(8);
    let mut gate = loop {
        match fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(s.root.path().join("gate"))
        {
            Ok(file) => break file,
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) && Instant::now() < end => {
                s.pump(Duration::from_millis(20))
            }
            Err(e) => panic!("open release FIFO: {e}"),
        }
    };
    gate.write_all(b"release\n").unwrap();
    s.finished(fg, 7);
    assert_eq!(
        fs::read_to_string(s.root.path().join("received"))
            .unwrap()
            .trim(),
        "payload"
    );
}

#[test]
fn completed_stage_survives_foreground_resume() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture("left.sh", "exit 3\n");
    s.write_fixture("right.sh", "echo $$ > right.pid\nkill -STOP $$\nexit 7\n");
    s.stopped("sh left.sh < /dev/null | sh right.sh");
    let fg = s.send("fg");
    s.finished(fg, 7);
}

impl Session {
    fn fifo(&self, name: &str) {
        nix::unistd::mkfifo(
            &self.root.path().join(name),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
    }

    fn release(&mut self, name: &str) {
        use std::os::unix::fs::OpenOptionsExt;
        let end = Instant::now() + Duration::from_secs(8);
        let mut gate = loop {
            match fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(self.root.path().join(name))
            {
                Ok(file) => break file,
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) && Instant::now() < end => {
                    self.pump(Duration::from_millis(20))
                }
                Err(e) => panic!("release {name}: {e}"),
            }
        };
        gate.write_all(b"release\n").unwrap();
    }
}

#[test]
fn stopped_read_substitution_survives_two_foreground_intervals() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.fifo("started");
    s.fifo("gate");
    s.fifo("linger");
    s.write_fixture("producer.sh", "echo $$ > producer.pid\necho $PPID > helper.pid\necho ready > started\nread release < gate\nprintf retained-input\nread linger < linger\n");
    s.write_fixture("outer.sh", "echo $$ > child.pid\necho $PPID > child.parent\nread ready < started\nkill -STOP $$\necho first > first-resume\nkill -STOP $$\necho second > second-resume\nhead -c 14 \"$1\" > actual\nexit 7\n");
    s.stopped("sh outer.sh <(sh producer.sh)");
    let helper = Pid::from_raw(
        fs::read_to_string(s.root.path().join("helper.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap(),
    );
    assert!(
        getpgid(Some(helper)).is_ok(),
        "stopping the consumer must not reap its Read helper"
    );
    let first = s.send("fg");
    s.until(|s| {
        s.root.path().join("first-resume").exists()
            && s.contains(first, b"Stopped")
            && s.contains(first, b"\x1b]133;B")
    });
    assert!(
        getpgid(Some(helper)).is_ok(),
        "re-stopping must retain the same Read helper"
    );
    let second = s.send("fg");
    s.until(|s| s.root.path().join("second-resume").exists());
    s.release("gate");
    s.finished(second, 7);
    assert_eq!(
        fs::read_to_string(s.root.path().join("actual")).unwrap(),
        "retained-input"
    );
    assert!(
        getpgid(Some(helper)).is_err(),
        "completed foreground consumer must synchronously reap a lingering Read helper"
    );
}

#[test]
fn stopped_write_substitution_drains_to_eof_after_foreground_completion() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.fifo("started");
    s.fifo("after-drain");
    s.write_fixture(
        "consumer.sh",
        "echo $$ > producer.pid\necho ready > started\ncat > actual\necho drained > drained\nread release < after-drain\n",
    );
    s.write_fixture("outer.sh", "echo $$ > child.pid\necho $PPID > child.parent\nread ready < started\nprintf first > \"$1\"\nkill -STOP $$\nprintf second > \"$1\"\nexit 7\n");
    s.stopped("sh outer.sh >(sh consumer.sh)");
    assert!(
        !s.root.path().join("drained").exists(),
        "a stopped writer is not EOF"
    );
    let fg = s.send("fg");
    s.finished(fg, 7);
    s.until(|s| s.root.path().join("drained").exists());
    assert_eq!(
        fs::read_to_string(s.root.path().join("actual")).unwrap(),
        "firstsecond"
    );
    assert!(
        !s.fixtures.is_empty(),
        "a live asynchronous consumer remains owned for failure cleanup"
    );
    s.release("after-drain");
}

#[test]
fn argumentless_cd_uses_changed_home_on_interactive_terminal() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let home = s.root.path().join("logical home");
    fs::create_dir(&home).unwrap();
    s.write_fixture("logical home/tag", "LOGICAL-HOME-TARGET\n");
    let assigned = s.send(&format!("HOME=\"{}\"", home.display()));
    s.finished(assigned, 0);
    let moved = s.send("cd");
    s.finished(moved, 0);
    let inspect = s.send("cat tag");
    s.finished(inspect, 0);
    s.until(|s| s.contains(inspect, b"LOGICAL-HOME-TARGET"));
    let empty = s.send("HOME=");
    s.finished(empty, 0);
    let rejected = s.send("cd");
    s.finished(rejected, 1);
    s.until(|s| s.contains(rejected, b"cd: HOME not set or empty"));
    let inspect = s.send("cat tag");
    s.finished(inspect, 0);
    s.until(|s| s.contains(inspect, b"LOGICAL-HOME-TARGET"));
}

#[test]
fn failed_cd_minus_has_no_auto_output_and_preserves_interactive_navigation() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let a = s.root.path().join("a");
    let home = s.root.path().join("logical home");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&home).unwrap();
    s.write_fixture("a/tag", "CD-MINUS-A-TARGET\n");
    s.write_fixture("logical home/notdir", "file");
    let pushed = s.send(&format!("pushd \"{}\" > /dev/null", a.display()));
    s.finished(pushed, 0);
    for target in [s.root.path().join("missing"), home.join("notdir")] {
        let entered = s.send(&format!("cd \"{}\"", a.display()));
        s.finished(entered, 0);
        let assigned = s.send(&format!("HOME=\"{}\"", home.display()));
        s.finished(assigned, 0);
        let entered = s.send("cd");
        s.finished(entered, 0);
        let assigned = s.send(&format!("OLDPWD=\"{}\"", target.display()));
        s.finished(assigned, 0);
        let before = s.send("dirs -v > before-stack");
        s.finished(before, 0);
        let rejected = s.send("cd - > minus-output");
        s.finished(rejected, 1);
        s.until(|s| s.contains(rejected, b"cd:"));
        assert_eq!(
            fs::read(home.join("minus-output")).unwrap(),
            Vec::<u8>::new()
        );
        let checked = s.send("dirs -v > after-stack; cmp before-stack after-stack");
        s.finished(checked, 0);
        let assigned = s.send(&format!("OLDPWD=\"{}\"", a.display()));
        s.finished(assigned, 0);
        let back = s.send("cd - > successful-output");
        s.finished(back, 0);
        assert_eq!(
            fs::read_to_string(home.join("successful-output"))
                .unwrap()
                .trim(),
            a.display().to_string()
        );
        let inspect = s.send("cat tag");
        s.finished(inspect, 0);
        s.until(|s| s.contains(inspect, b"CD-MINUS-A-TARGET"));
    }
    let popped = s.send("popd > /dev/null");
    s.finished(popped, 0);
    let inspect = s.send("pwd > recovered-cwd");
    s.finished(inspect, 0);
    assert_eq!(
        fs::read_to_string(s.root.path().join("recovered-cwd"))
            .unwrap()
            .trim(),
        s.root.path().canonicalize().unwrap().display().to_string()
    );
}

#[test]
fn prompt_evaluates_a_single_lisp_form_in_the_current_shell() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let definition = s.send("  (define price 120)  ");
    s.finished(definition, 0);
    assert!(s.contains(definition, b"120\r\n"));
    let nested = s.send("(* price (+ 1 2))");
    s.finished(nested, 0);
    assert!(s.contains(nested, b"360\r\n"));
    let quoted = s.send("(nth 1 '(41 42))");
    s.finished(quoted, 0);
    assert!(s.contains(quoted, b"42\r\n"));
    let export = s.send("blocks export --last 1 -o forms.md");
    s.finished(export, 0);
    let book = fs::read_to_string(s.root.path().join("forms.md")).unwrap();
    assert!(book.contains(r"dogesh -l '(nth 1 '\''(41 42))'"), "{book}");
    let literal = s.send("(begin \"$(echo expanded) |! )\")");
    s.finished(literal, 0);
    assert!(s.contains(literal, b"$(echo expanded) |! )\r\n"));
    let failure = s.send("(+ unknown-price 1)");
    s.finished(failure, 1);
    assert!(s.contains(failure, b"is not defined"));
    let status = s.send("echo STATUS:$?");
    s.finished(status, 0);
    assert!(s.contains(status, b"STATUS:1"));
    let explicit = s.send("lisp '(print (+ price 4))'");
    s.finished(explicit, 0);
    assert!(s.contains(explicit, b"124\r\n"));
    let ambiguous = s.send("(echo hello)");
    s.finished(ambiguous, 1);
    assert!(s.contains(ambiguous, b"\"echo\" is not defined"));
    let group = s.send("(echo hello);");
    s.finished(group, 0);
    assert!(s.contains(group, b"hello\r\n"));
    let shell = s.send("(echo first) && (echo second)");
    s.finished(shell, 0);
    assert!(s.contains(shell, b"second\r\n"));
}

#[test]
fn tab_completes_local_bindings_in_both_lisp_prompts() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.complete(
        "(let ((local-cost 20) (local-total (+ local-co",
        "(+ local-cost",
    );
    s.complete(" 1))) (* local-to", "(* local-total");
    let direct = s.send(" 2))");
    s.finished(direct, 0);
    assert!(s.contains(direct, b"42\r\n"));

    let start = s.send("lisp");
    s.until(|s| s.contains(start, b"lisp> "));
    let first = s.send("(defun invoice (item-price)");
    s.until(|s| s.contains(first, b"....> "));
    s.complete("  (let ((local-tax 2)) (+ item-pr", "(+ item-price");
    s.complete(" local-ta", "item-price local-tax");
    let second = s.send(")))");
    s.until(|s| s.contains(second, b"\r\nlisp> "));
    let call = s.send("(invoice 40)");
    s.until(|s| s.contains(call, b"\r\n42\r\nlisp> "));
    s.send(":quit");
    s.finished(start, 0);
    s.exit_shell();
}

#[test]
fn tab_completes_live_lisp_names_in_both_prompts() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let define = s.send("(define unit-price 7)");
    s.finished(define, 0);
    s.complete("(defu", "(defun");
    let function = s.send(" scale-price (n) (* n 3))");
    s.finished(function, 0);
    s.complete("(scale-pr", "(scale-price");
    s.complete(" unit-pr", "scale-price unit-price");
    let direct = s.send(")");
    s.finished(direct, 0);
    assert!(s.contains(direct, b"21\r\n"));

    let start = s.send("lisp");
    s.until(|s| s.contains(start, b"lisp> "));
    s.complete("(scale-pr", "(scale-price");
    let first = s.send("");
    s.until(|s| s.contains(first, b"....> "));
    s.complete("unit-pr", "unit-price");
    let rest = s.send(")");
    s.until(|s| s.contains(rest, b"\r\n21\r\nlisp> "));
    s.complete("unit-pr", "unit-price");
    let variable = s.send("");
    s.until(|s| s.contains(variable, b"\r\n7\r\nlisp> "));
    s.complete("(leng", "(length");
    let builtin = s.send(" '(1 2 3))");
    s.until(|s| s.contains(builtin, b"\r\n3\r\nlisp> "));
    s.send(":quit");
    s.finished(start, 0);
    s.exit_shell();
}

#[test]
fn rerun_preserves_shell_groups_and_direct_lisp_forms() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let abbr = s.send("abbr -a grp '(echo hello)'");
    s.finished(abbr, 0);
    for (command, result) in [("grp", "hello"), ("(+ 20 22)", "42")] {
        let first = s.send(command);
        s.finished(first, 0);
        let rerun = s.send("blocks rerun 1");
        s.until(|s| s.contains(rerun, b"[y/N]"));
        s.send("y");
        s.until(|s| s.contains(rerun, b"blocks run:") && s.contains(rerun, b"\x1b]133;B"));
        assert!(
            s.contains(rerun, format!("{result}\r\n").as_bytes()),
            "{command}"
        );
    }
}

#[test]
fn interactive_lisp_reuses_shell_definitions_and_recovers_on_the_terminal() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let modes = nix::sys::termios::tcgetattr(&s.master).unwrap();
    let before = s.send("lisp '(define price 120)'");
    s.finished(before, 0);

    let start = s.send("lisp");
    s.until(|s| s.contains(start, b"lisp> "));
    let first = s.send("(define total (* price");
    s.until(|s| s.contains(first, b"\r\n....> "));
    let second = s.send("3))");
    s.until(|s| s.contains(second, b"\r\n360\r\nlisp> "));
    let program = s.send("(define fee 5) (+ total fee) ;; (");
    s.until(|s| s.contains(program, b"\r\n365\r\nlisp> "));
    let string = s.send("\"hello )");
    s.until(|s| s.contains(string, b"\r\n....> "));
    let end = s.send("world\"");
    s.until(|s| s.contains(end, b"\r\nhello )\r\nworld\r\nlisp> "));
    let pasted = s.send("\x1b[200~(define tax 2)\r\n(+ tax fee)\x1b[201~");
    s.until(|s| s.contains(pasted, b"\r\n7\r\nlisp> "));

    let syntax = s.send(")");
    s.until(|s| s.contains(syntax, b"Parse error") && s.contains(syntax, b"\r\nlisp> "));
    let runtime = s.send("(unknown-lisp-function)");
    s.until(|s| s.contains(runtime, b"is not defined") && s.contains(runtime, b"\r\nlisp> "));
    let incomplete = s.send("(set total 0) (define total");
    s.until(|s| s.contains(incomplete, b"\r\n....> "));
    let cancel = s.output.len();
    s.master.write_all(b"999\x03").unwrap();
    s.until(|s| s.contains(cancel, b"\r\nlisp> "));
    let recovered = s.send("(+ total 7)");
    s.until(|s| s.contains(recovered, b"\r\n367\r\nlisp> "));

    s.send(":quit");
    s.finished(start, 0);
    assert_eq!(nix::sys::termios::tcgetattr(&s.master).unwrap(), modes);
    let after = s.send("lisp '(print (+ total fee))'");
    s.finished(after, 0);
    assert!(s.contains(after, b"365\r\n"));
    s.exit_shell();
}

#[test]
fn interactive_lisp_requires_terminal_io_and_returns_on_eof() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture("forms", "(print 42)\n");
    let other = openpty(None, None).unwrap();
    let destination = nix::unistd::ttyname(&other.slave).unwrap();
    let redirect = format!("lisp > {}", destination.display());
    for command in ["lisp < forms", "lisp > result", &redirect] {
        let offset = s.send(command);
        s.until(|s| s.contains(offset, b"lisp> ") || s.contains(offset, b"\x1b]133;D;"));
        assert!(!s.contains(offset, b"lisp> "));
        s.finished(offset, 1);
    }
    let start = s.send("lisp");
    s.until(|s| s.contains(start, b"lisp> "));
    s.master.write_all(b"\x04").unwrap();
    s.finished(start, 0);
    let after = s.send("echo back-in-shell");
    s.finished(after, 0);
    s.exit_shell();
}

#[test]
fn interactive_lisp_merged_error_precedes_the_next_prompt() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let start = s.send("lisp 2>&1");
    s.until(|s| s.contains(start, b"lisp> "));
    let error = s.send("(missing-function)");
    s.until(|s| s.contains(error, b"is not defined") && s.contains(error, b"\r\nlisp> "));
    assert!(s.contains(error, b"is not defined\r\nlisp> "));
    s.send(":quit");
    s.finished(start, 0);
    s.exit_shell();
}

#[test]
fn interactive_lisp_shell_forms_restore_terminal_after_ctrl_c() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    s.write_fixture(
        "interrupt.sh",
        "echo $$ > child.pid\necho ready > started\nsleep 30\n",
    );
    let modes = nix::sys::termios::tcgetattr(&s.master).unwrap();
    for form in ["sh", "sh!"] {
        let _ = fs::remove_file(s.root.path().join("started"));
        let offset = s.send(&format!("lisp '({form} \"sh interrupt.sh\")'"));
        s.until(|s| s.root.path().join("started").exists());
        s.master.write_all(b"\x03").unwrap();
        s.finished(offset, 0);
        assert_eq!(nix::sys::termios::tcgetattr(&s.master).unwrap(), modes);
        let recovered = s.send("echo lisp-prompt-ready");
        s.finished(recovered, 0);
        assert!(s.contains(recovered, b"lisp-prompt-ready"));
    }
}

#[test]
fn incomplete_unicode_input_can_be_fixed_and_followed_by_ascii() {
    let _serial = common::serial_guard();
    let mut s = Session::new();
    let first = s.output.len();
    s.master.write_all("echo '日🐕".as_bytes()).unwrap();
    s.until(|s| s.contains(first, "日🐕".as_bytes()));
    let end = s.send("' > fixed");
    s.finished(end, 0);
    assert_eq!(
        fs::read_to_string(s.root.path().join("fixed")).unwrap(),
        "日🐕\n"
    );
    let next = s.send("false");
    s.finished(next, 1);
    let next = s.send("echo ascii > next");
    s.finished(next, 0);
    assert_eq!(
        fs::read_to_string(s.root.path().join("next")).unwrap(),
        "ascii\n"
    );
}
