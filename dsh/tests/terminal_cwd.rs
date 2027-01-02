//! Byte capture on an owned controlling PTY; never print terminal payloads.
mod common;
#[path = "terminal_cwd/editor_git.rs"]
mod editor_git;
#[path = "terminal_cwd/pick.rs"]
mod pick;
#[path = "terminal_cwd/resume.rs"]
mod resume;

use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::pty::{Winsize, openpty};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Capture {
    child: Child,
    master: File,
    bytes: Vec<u8>,
    file: File,
    // Release only after the child and its PTY have been dropped.
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Capture {
    fn read_once(&mut self) -> bool {
        let mut buffer = [0; 8192];
        match self.master.read(&mut buffer) {
            Ok(0) => false,
            Ok(n) => {
                self.file.write_all(&buffer[..n]).unwrap();
                self.bytes.extend_from_slice(&buffer[..n]);
                true
            }
            Err(e) => matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            ),
        }
    }

    // The prompt marker is flushed before the REPL resumes its input stream.
    // After a picker, wait for the editor to handle a harmless redraw before
    // sending another command. Only the redraw probe may be repeated.
    fn wait_for_editor(&mut self) {
        let before = self.bytes.len();
        let mut master = self.master.try_clone().unwrap();
        let mut next_probe = Instant::now();
        self.pump(|bytes| {
            if count(&bytes[before..], b"\x1b[2J") > 0 {
                return true;
            }
            if Instant::now() >= next_probe {
                master.write_all(b"\x0c").unwrap(); // Ctrl+L
                next_probe = Instant::now() + Duration::from_millis(100);
            }
            false
        });
    }

    fn pump(&mut self, mut predicate: impl FnMut(&[u8]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while self.read_once() {
            if predicate(&self.bytes) {
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            predicate(&self.bytes),
            "owned PTY deadline; raw bytes retained only in capture file"
        );
    }
}

fn count(bytes: &[u8], needle: &[u8]) -> usize {
    bytes.windows(needle.len()).filter(|w| *w == needle).count()
}

fn start_capture(root: &tempfile::TempDir, cwd: &std::path::Path) -> Capture {
    start_with_args(root, cwd, &[])
}

fn start_with_args(root: &tempfile::TempDir, cwd: &std::path::Path, args: &[&str]) -> Capture {
    // Keep other captures from spawning between openpty and close-on-exec.
    let serial = common::serial_guard();
    let pty = openpty(
        Some(&Winsize {
            ws_row: 40,
            ws_col: 160,
            ws_xpixel: 0,
            ws_ypixel: 0,
        }),
        None,
    )
    .unwrap();
    let master = File::from(pty.master);
    let slave = File::from(pty.slave);
    for fd in [&master, &slave] {
        fcntl(fd, FcntlArg::F_SETFD(FdFlag::FD_CLOEXEC)).unwrap();
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dogesh"));
    cmd.args(args)
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .envs(common::process::contract_env(root))
        .env("TERM", "xterm")
        .env("VISUAL", "true")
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
    Capture {
        _serial: serial,
        child: cmd.spawn().unwrap(),
        master,
        bytes: vec![],
        file: File::create(root.path().join("terminal.bin")).unwrap(),
    }
}

#[test]
fn hostile_cwd_is_data_on_owned_pty_and_redraw_keeps_markers() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/dogesh");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.lisp"), "(pref-status-line t)\n").unwrap();
    let cwd = root
        .path()
        .join("repo\x07\x1b]52;c;payload\x1b\\\r\n\u{85}\u{9c}日本 %?#");
    fs::create_dir(&cwd).unwrap();
    fs::create_dir(cwd.join(".git")).unwrap();
    let mut capture = start_capture(&root, &cwd);
    let a = b"\x1b]133;A\x1b\\";
    let b = b"\x1b]133;B\x1b\\";
    let scroll_region = b"\x1b[1;39r";
    capture.pump(|bytes| count(bytes, b) == 1 && count(bytes, scroll_region) > 0);
    assert_eq!(count(&capture.bytes, a), 1);
    assert_eq!(count(&capture.bytes, b"\x1b]7;file://"), 1);
    assert_eq!(count(&capture.bytes, b"\x1b]52;"), 0);
    assert_eq!(
        count(
            &capture.bytes,
            b"%07%1B%5D52%3Bc%3Bpayload%1B%5C%0D%0A%C2%85%C2%9C%E6%97%A5%E6%9C%AC%20%25%3F%23"
        ),
        1
    );
    assert!(
        count(
            &capture.bytes,
            br"repo\u{7}\u{1b}]52;c;payload\u{1b}\\r\n\u{85}\u{9c}"
        ) >= 1
    );
    let before = capture.bytes.len();
    // Editing the current input redraws it without starting a new prompt.
    capture.master.write_all(b"x").unwrap();
    let redraw_started = Instant::now();
    capture.pump(|bytes| {
        redraw_started.elapsed() >= Duration::from_millis(150)
            && bytes.len() > before
            && count(&bytes[before..], b"x") > 0
    });
    assert_eq!(count(&capture.bytes, a), 1);
    assert_eq!(count(&capture.bytes, b), 1);
    assert_eq!(count(&capture.bytes, b"\x1b]52;"), 0);

    let before_editor = capture.bytes.len();
    capture.master.write_all(b"\x18\x05").unwrap();
    let cwd_label = br"repo\u{7}\u{1b}";
    capture.pump(|bytes| count(&bytes[before_editor..], cwd_label) > 0);
    let redraw = &capture.bytes[before_editor..];
    let label_at = redraw
        .windows(cwd_label.len())
        .position(|w| w == cwd_label)
        .unwrap();
    assert!(
        count(&redraw[..label_at], b"\x1b[1A\x1b[J") > 0,
        "clear the old prompt before redrawing the draft"
    );
    assert!(
        count(&redraw[..label_at], scroll_region) > 0,
        "reserve the status row before redrawing the draft"
    );
    assert_eq!(count(&capture.bytes, a), 1);
    assert_eq!(count(&capture.bytes, b), 1);
    assert!(cwd.is_dir());
}

#[test]
fn background_submit_respects_continuation_and_short_circuit() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"false &&\x1b\r").unwrap();
    shell.pump(|b| count(b, b"..> ") > 0);
    shell
        .master
        .write_all(b"echo wrong > skipped\x1b\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    shell.master.write_all(b"wait\r").unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    assert!(!root.path().join("skipped").exists());
    let before = shell.bytes.len();
    shell.master.write_all(b"true &&\r").unwrap();
    shell.pump(|b| count(&b[before..], b"..> ") > 0);
    shell.master.write_all(b"echo yes > ran\x1b\r").unwrap();
    shell.pump(|b| count(b, prompt) == 4);
    shell.master.write_all(b"wait\r").unwrap();
    shell.pump(|b| count(b, prompt) == 5);
    assert_eq!(
        fs::read_to_string(root.path().join("ran")).unwrap(),
        "yes\n"
    );
}

#[test]
fn clearing_and_interrupting_restore_the_right_draft_and_prompt() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    // Undo the X after clearing. The cursor should return between a and b.
    shell
        .master
        .write_all(b"echo ab\x1b[DX\x0c\x1fY\x05 > result\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) >= 2);
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        "aYb\n"
    );
    assert_eq!(count(&shell.bytes, prompt), 2);
    shell.master.write_all(b"false &&\r").unwrap();
    shell.pump(|b| count(b, b"..> ") > 0);
    let before = shell.bytes.len();
    shell.master.write_all(b"\x03").unwrap();
    shell.pump(|b| count(&b[before..], prompt) == 1);
    assert_eq!(count(&shell.bytes[before..], b"..> "), 0);
    shell.master.write_all(b"echo fresh > next\r").unwrap();
    shell.pump(|b| count(b, prompt) == 4);
    assert_eq!(
        fs::read_to_string(root.path().join("next")).unwrap(),
        "fresh\n"
    );
}

#[test]
fn block_picker_rejects_aliases_that_can_change_the_argument_position() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"alias 'save=echo ok >'\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    shell.master.write_all(b"echo value\r").unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    shell.master.write_all(b"save \x0f").unwrap();
    shell.pump(|b| count(b, b"\x1b[?1049h") > 0);
    shell.master.write_all(b"v").unwrap();
    shell.pump(|b| count(b, b"Place cursor") > 0 || count(b, b"Insert value") > 0);
    assert_eq!(count(&shell.bytes, b"Insert value"), 0);
}

#[test]
fn block_picker_inserts_one_literal_argument_without_submitting_the_draft() {
    let root = tempfile::tempdir().unwrap();
    let value = r"O'Reilly 日本\path $(echo nope) ; * $HOME";
    fs::write(
        root.path().join("items"),
        serde_json::json!({"name": value}).to_string(),
    )
    .unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"cat items\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    shell
        .master
        .write_all(b"printf '<%s>\\n'  end > result")
        .unwrap();
    for _ in 0.." end > result".len() {
        shell.master.write_all(b"\x1b[D").unwrap();
    }
    shell.master.write_all(b"\x0f").unwrap();
    shell.pump(|b| count(b, b"\x1b[?1049h") > 0);
    shell.master.write_all(b"v").unwrap();
    shell.pump(|b| count(b, b"Preview:") > 0);
    shell.master.write_all(b"\r").unwrap();
    shell.pump(|b| count(b, b"\x1b[?1049l") > 0);
    assert!(!root.path().join("result").exists());
    shell.master.write_all(b"\r").unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        format!("<{value}>\n<end>\n")
    );
}

#[test]
fn rerunning_a_block_replaces_the_entire_continuation() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell
        .master
        .write_all(b"echo selected >> selected\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    shell
        .master
        .write_all(b"echo unfinished > unintended &&\r")
        .unwrap();
    shell.pump(|b| count(b, b"..> ") > 0);
    shell.master.write_all(b"\x0f").unwrap();
    shell.pump(|b| count(b, b"\x1b[?1049h") > 0);
    shell.master.write_all(b"r").unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    assert_eq!(
        fs::read_to_string(root.path().join("selected")).unwrap(),
        "selected\nselected\n"
    );
    assert!(!root.path().join("unintended").exists());
}

#[test]
fn background_submission_expands_the_same_abbreviation_as_enter() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/dogesh");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.lisp"),
        "(abbr \"sampleabbr\" \"echo matched >> result\")\n",
    )
    .unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"sampleabbr\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    shell.master.write_all(b"sampleabbr\x1b\r").unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    shell.master.write_all(b"wait\r").unwrap();
    shell.pump(|b| count(b, prompt) == 4);
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        "matched\nmatched\n"
    );
}

#[test]
fn author_search_reads_saved_events_while_the_startup_migration_waits() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data/dogesh");
    fs::create_dir_all(&data).unwrap();
    let conn = rusqlite::Connection::open(data.join("dsh_cmd_history.db")).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
        CREATE TABLE command_events(id INTEGER PRIMARY KEY, command TEXT, cwd TEXT,
            started_at INTEGER, duration_ms INTEGER, exit_code INTEGER, session_id TEXT,
            hostname TEXT, author TEXT, output TEXT);
        INSERT INTO command_events(id,command,started_at,author) VALUES(1,'saved event',1,'human');
        BEGIN IMMEDIATE;",
    )
    .unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell
        .master
        .write_all(b"history --author human --json > events\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    let events: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("events")).unwrap()).unwrap();
    assert_eq!(events[0]["command"], "saved event");
    conn.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn completion_executes_quoted_paths_on_an_owned_pty() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/dogesh");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.lisp"),
        "(set-suggestion-mode 'off)\n(setenv \"DOGESH_COMPLETION_FISH_FALLBACK\" \"off\")\n",
    )
    .unwrap();
    fs::write(root.path().join("space report"), "report\n").unwrap();
    fs::create_dir(root.path().join("nested folder")).unwrap();
    fs::write(root.path().join("nested folder/child file"), "child\n").unwrap();

    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|bytes| count(bytes, prompt) == 1);

    shell.master.write_all(b"cat 'space rep\t").unwrap();
    shell.pump(|bytes| count(bytes, b"'space report'") > 0);
    shell.master.write_all(b" > result\r").unwrap();
    shell.pump(|bytes| count(bytes, prompt) == 2);
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        "report\n"
    );

    shell.master.write_all(b"cat 'nested fol\t").unwrap();
    shell.pump(|bytes| count(bytes, b"'nested folder/") > 0);
    shell.master.write_all(b"child fi\x1b[Z").unwrap();
    shell.pump(|bytes| count(bytes, b"'nested folder/child file'") > 0);
    shell.master.write_all(b" >> result\r").unwrap();
    shell.pump(|bytes| count(bytes, prompt) == 3);

    let start = shell.bytes.len();
    shell
        .master
        .write_all(b"echo $(cat 'space rep')\x1b[D\x1b[D\t")
        .unwrap();
    shell.pump(|bytes| count(&bytes[start..], b"'space report'") > 0);
    shell.master.write_all(b"\x05 >> result\r").unwrap();
    shell.pump(|bytes| count(bytes, prompt) == 4);
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        "report\nchild\nreport\n"
    );
}

#[test]
fn input_stash_survives_an_intervening_command_on_owned_pty() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/dogesh");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.lisp"),
        r#"(bind "ctrl-x j" "stash-input")
(bind "ctrl-x k" "restore-input")
"#,
    )
    .unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"true &&\r").unwrap();
    shell.pump(|b| count(b, b"..> ") > 0);
    shell
        .master
        .write_all(b"echo ab\x1b[D\x18jecho other > first\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) >= 2);
    assert_eq!(
        fs::read_to_string(root.path().join("first")).unwrap(),
        "other\n"
    );
    shell.master.write_all(b"\x18kX\x05 > second\r").unwrap();
    shell.pump(|b| count(b, prompt) >= 3);
    assert_eq!(
        fs::read_to_string(root.path().join("second")).unwrap(),
        "aXb\n"
    );
    assert_eq!(count(&shell.bytes, prompt), 3);
}

#[test]
fn prompt_keeps_chat_and_rejects_heredoc_paste_as_one_input() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"! hello\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    assert!(count(&shell.bytes, b"AI_CHAT_API_KEY") > 0);
    assert_eq!(count(&shell.bytes, b"--allow-chat"), 0);
    shell
        .master
        .write_all(b"\x1b[200~cat <<END\necho BODY > body\nEND\necho AFTER > after\x1b[201~\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 3);
    assert!(count(&shell.bytes, b"unsupported here-document") > 0);
    assert!(!root.path().join("body").exists());
    assert!(!root.path().join("after").exists());
    shell.master.write_all(b"echo ok > recovered\r").unwrap();
    shell.pump(|b| count(b, prompt) == 4);
    assert_eq!(
        fs::read_to_string(root.path().join("recovered")).unwrap(),
        "ok\n"
    );
}

#[test]
fn ambiguous_paste_stops_before_side_effects_and_keeps_the_prompt() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start_capture(&root, root.path());
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    for (i, (input, diagnostic)) in [
        (
            "echo before > before\nnames=(echo ran > ran)",
            "array assignment",
        ),
        ("[[ -d . ]] || echo wrong > ran", "unsupported [["),
    ]
    .iter()
    .enumerate()
    {
        write!(shell.master, "\x1b[200~{input}\x1b[201~").unwrap();
        shell.pump(|b| count(b, b"Paste:") == i + 1 && count(b, diagnostic.as_bytes()) > 0);
        assert_eq!(count(&shell.bytes, prompt), i + 1);
        assert!(!root.path().join("before").exists());
        assert!(!root.path().join("ran").exists());
        shell.master.write_all(b"\r").unwrap();
        shell.pump(|b| count(b, prompt) == i + 2);
        assert!(count(&shell.bytes, diagnostic.as_bytes()) >= 2);
        assert!(!root.path().join("before").exists());
        assert!(!root.path().join("ran").exists());
    }
    shell.master.write_all(b"echo ok > recovered\r").unwrap();
    shell.pump(|b| count(b, prompt) == 4);
    assert_eq!(fs::read(root.path().join("recovered")).unwrap(), b"ok\n");
}

#[test]
fn private_session_keeps_local_recall_without_persisting_history() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config/dogesh");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.lisp"),
        "(pref-command-ledger \"output\")\n",
    )
    .unwrap();
    let mut shell = start_with_args(&root, root.path(), &["--private"]);
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    assert!(count(&shell.bytes, b"[private]") > 0);
    for (i, line) in [
        "echo session-only-42",
        "history --json > events",
        "blocks list --scope persistent --json > ledger",
        "cd home",
    ]
    .iter()
    .enumerate()
    {
        write!(shell.master, "{line}\r").unwrap();
        shell.pump(|b| count(b, prompt) == i + 2);
    }
    let entries: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("events")).unwrap()).unwrap();
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["entry"] == "echo session-only-42")
    );
    let events: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("ledger")).unwrap()).unwrap();
    assert_eq!(events, serde_json::json!([]));
    shell.master.write_all(b"exit\r").unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while shell.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "private shell failed to exit");
        // Keep draining the slave's final output until the shell is reaped.
        shell.read_once();
        std::thread::sleep(Duration::from_millis(10));
    }
    for name in [
        "dsh_cmd_history.db",
        "dsh_directory_history.db",
        "timing.json",
    ] {
        assert!(
            !root.path().join("data/dogesh").join(name).exists(),
            "{name}"
        );
    }
    assert!(!root.path().join("state/dogesh/debug.log").exists());
}

#[test]
fn gcd_waits_for_acceptance_and_changes_the_parent_directory_only_on_selection() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    let target = cwd.join("needle 日本 $HOME; 'repo'");
    fs::create_dir(&target).unwrap();
    let rrc = cwd.join("rrc");
    fs::write(
        &rrc,
        r#"#!/bin/sh
printf '%s\n' "$PWD/other" "$PWD/needle 日本 \$HOME; 'repo'"
"#,
    )
    .unwrap();
    fs::set_permissions(rrc, fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = start_capture(&root, &cwd);
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"export PATH=.:$PATH\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);

    let steps = [
        ("gcd", "other", b'\x1b'),
        ("gcd needle", "repo'", b'\x03'),
        ("gcd zzznomatch", "gcd>", b'\r'),
        ("gcd needle ignored", "repo'", b'\r'),
    ];
    for (i, (command, marker, key)) in steps.iter().enumerate() {
        let before = shell.bytes.len();
        write!(shell.master, "{command}\r").unwrap();
        // Skim can redraw individual digits of the match count. Wait for
        // the candidate itself inside the picker's alternate screen.
        shell.pump(|b| {
            let frame = &b[before..];
            count(frame, b"gcd>") > 0 && count(frame, marker.as_bytes()) > 0
        });
        shell.master.write_all(&[*key]).unwrap();
        shell.pump(|b| count(b, prompt) == 3 + i);
        shell.wait_for_editor();
        assert_eq!(count(&shell.bytes[before..], b"\x1b]133;D;0\x1b\\"), 1);
    }

    shell
        .master
        .write_all(b"dirs > stack; cd -; pwd > returned\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 3 + steps.len());
    assert_eq!(
        fs::read_to_string(target.join("stack")).unwrap().trim(),
        target.to_str().unwrap()
    );
    assert_eq!(
        fs::read_to_string(cwd.join("returned")).unwrap().trim(),
        cwd.to_str().unwrap()
    );
}

#[test]
fn ed_opens_one_literal_path_without_changing_directory() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    let target = cwd.join("needle 日本 $HOME; 'repo'");
    fs::create_dir(&target).unwrap();
    for (name, body) in [
        (
            "rrc",
            r#"printf '%s\n' "$PWD/other" "$PWD/needle 日本 \$HOME; 'repo'""#,
        ),
        ("emacsclient", r#"printf '%s\n' "$@" >> opened"#),
    ] {
        let path = cwd.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut shell = start_capture(&root, &cwd);
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell
        .master
        .write_all(b"export PATH=.:$PATH; export HERDR_ENV=1; export DISPLAY=localhost:10.0\r")
        .unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    for (i, key) in b"\x1b\r".iter().enumerate() {
        let before = shell.bytes.len();
        shell.master.write_all(b"ed needle\r").unwrap();
        shell.pump(|b| count(&b[before..], b"ed>") > 0 && count(&b[before..], b"repo'") > 0);
        shell.master.write_all(&[*key]).unwrap();
        shell.pump(|b| count(b, prompt) == 3 + i);
        shell.wait_for_editor();
        assert_eq!(count(&shell.bytes[before..], b"\x1b]133;D;0\x1b\\"), 1);
        if i == 0 {
            assert!(!cwd.join("opened").exists());
        }
    }
    let display = if cfg!(target_os = "macos") {
        ""
    } else {
        "--display=localhost:10.0\n"
    };
    assert_eq!(
        fs::read_to_string(cwd.join("opened")).unwrap(),
        format!(
            "--create-frame\n--no-wait\n{display}--\n{}\n",
            target.display()
        )
    );
    shell.master.write_all(b"pwd > after\r").unwrap();
    shell.pump(|b| count(b, prompt) == 5);
    assert_eq!(
        fs::read_to_string(cwd.join("after")).unwrap().trim(),
        cwd.to_str().unwrap()
    );
}

#[test]
fn cdf_and_alt_o_pick_the_parent_and_preserve_the_draft() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    let target = cwd.join("日本 $HOME; 'src'");
    fs::create_dir(&target).unwrap();
    let fd = cwd.join("fd");
    fs::write(
        &fd,
        r#"#!/bin/sh
[ "$*" = "--type file --color=never --print0" ] || exit 2
printf '%s\000' "日本 \$HOME; 'src'/needle.txt" topfile
"#,
    )
    .unwrap();
    fs::set_permissions(fd, fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = start_capture(&root, &cwd);
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"export PATH=.:$PATH\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    let steps = [
        ("cdf", "topfile", b'\x1b'),
        ("cdf top", "topfile", b'\r'),
        ("cdf nofilehere", "cdf>", b'\r'),
        ("cdf needle ignored", "needle.txt", b'\r'),
    ];
    for (i, (command, marker, key)) in steps.iter().enumerate() {
        let before = shell.bytes.len();
        write!(shell.master, "{command}\r").unwrap();
        shell.pump(|b| {
            count(&b[before..], b"cdf>") > 0 && count(&b[before..], marker.as_bytes()) > 0
        });
        shell.master.write_all(&[*key]).unwrap();
        shell.pump(|b| count(b, prompt) == 3 + i);
        shell.wait_for_editor();
        assert_eq!(count(&shell.bytes[before..], b"\x1b]133;D;0\x1b\\"), 1);
    }
    shell.master.write_all(b"pwd > here; cd -\r").unwrap();
    shell.pump(|b| count(b, prompt) == 7);
    assert_eq!(
        fs::read_to_string(target.join("here")).unwrap().trim(),
        target.to_str().unwrap()
    );

    let before = shell.bytes.len();
    shell.master.write_all(b"pwd > draft\x1bo").unwrap();
    shell.pump(|b| count(&b[before..], b"cdf>") > 0 && count(&b[before..], b"needle.txt") > 0);
    shell.master.write_all(b"\r").unwrap();
    shell.pump(|b| count(&b[before..], b"\x1b[?1049l") > 0);
    shell.pump(|b| count(&b[before..], b"%24HOME%3B%20%27src%27\x1b\\") > 0);
    assert_eq!(count(&shell.bytes[before..], b"\x1b]7;file://"), 1);
    assert_eq!(count(&shell.bytes[before..], b"\x1b]133;A"), 0);
    assert!(!target.join("draft").exists());
    shell.master.write_all(b"\r").unwrap();
    shell.pump(|b| count(b, prompt) == 8);
    assert_eq!(
        fs::read_to_string(target.join("draft")).unwrap().trim(),
        target.to_str().unwrap()
    );
}

#[test]
fn gcd_dirty_only_offers_changes_and_uses_the_path_on_accept() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    for name in ["clean", "dirty repo"] {
        let dir = cwd.join(name);
        fs::create_dir(&dir).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&dir)
                .env_clear()
                .env("HOME", &cwd)
                .status()
                .unwrap()
                .success()
        );
    }
    fs::write(cwd.join("dirty repo/new"), "new").unwrap();
    let rrc = cwd.join("rrc");
    fs::write(
        &rrc,
        "#!/bin/sh\nprintf '%s\\n' \"$PWD/clean\" \"$PWD/dirty repo\"\n",
    )
    .unwrap();
    fs::set_permissions(rrc, fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = start_capture(&root, &cwd);
    let prompt = b"\x1b]133;B\x1b\\";
    shell.pump(|b| count(b, prompt) == 1);
    shell.master.write_all(b"export PATH=.:$PATH\r").unwrap();
    shell.pump(|b| count(b, prompt) == 2);
    for (i, key) in [27, 13].iter().enumerate() {
        let before = shell.bytes.len();
        shell.master.write_all(b"gcd --dirty\r").unwrap();
        shell.pump(|b| count(&b[before..], b"untracked=1") > 0);
        assert_eq!(count(&shell.bytes[before..], b"/clean"), 0);
        shell.master.write_all(&[*key]).unwrap();
        shell.pump(|b| count(b, prompt) == 3 + i);
        shell.wait_for_editor();
    }
    shell.master.write_all(b"pwd > selected\r").unwrap();
    shell.pump(|b| count(b, prompt) == 5);
    assert!(cwd.join("dirty repo/selected").is_file());
}
