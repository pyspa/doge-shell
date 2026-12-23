//! Break a single stream only in a child with a private terminal.
use super::common;
use crossterm::terminal::{enable_raw_mode, is_raw_mode_enabled};
use doge_shell::{environment::Environment, shell::Shell};
use nix::sys::termios::{FlushArg, tcflush, tcgetattr};
use nix::unistd::{Pid, dup, dup2_stderr, dup2_stdin, dup2_stdout, setsid};
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

const WORKER: &str = "DOGESH_TEST_EVAL_STREAM";

#[test]
fn replay_failure_is_local() {
    if let Ok(case) = std::env::var(WORKER) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(check_case(&case));
        return;
    }
    let _guard = common::serial_guard();
    let mut failures = Vec::new();
    for case in [
        "capture-out",
        "capture-err",
        "struct-err",
        "struct-capture",
        "struct-out",
        "diagnostic",
        "upstream",
        "reader",
        "gates",
        "automatic",
        "automatic-failed",
        "automatic-builtin",
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "output_failure::replay_failure_is_local",
            "--nocapture",
        ])
        .env_clear()
        .envs(common::process::contract_env(&home))
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("SAFETY_LEVEL", "loose")
        .env(WORKER, case)
        .current_dir(home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if case == "automatic-builtin" {
            std::fs::create_dir(home.path().join(".git")).unwrap();
            cmd.env("DOGESH_NO_TERMINAL_CONTROL", "1");
        }
        // SAFETY: setsid is async-signal-safe and isolates /dev/tty.
        unsafe {
            cmd.pre_exec(|| setsid().map(|_| ()).map_err(io::Error::from));
        }
        let child = cmd.spawn().unwrap();
        let pid = Pid::from_raw(child.id() as i32);
        let output = common::process::wait_child_with_output_deadline(
            child,
            pid,
            common::process::DEFAULT_CASE_TIMEOUT,
        )
        .unwrap();
        if !output.status.success() {
            failures.push(format!("{case}: {output:?}"));
            continue;
        }
        assert!(home.path().join("finished").is_file(), "{case}");
        if matches!(case, "capture-out" | "upstream" | "gates") || case.starts_with("automatic") {
            assert!(!String::from_utf8_lossy(&output.stdout).contains("payload"));
        }
        if case.starts_with("automatic") {
            assert!(String::from_utf8_lossy(&output.stderr).contains("stdout write error"));
        }
        if case == "automatic-builtin" {
            // The child test harness may print its test name on this line.
            assert_eq!(
                String::from_utf8_lossy(&output.stdout)
                    .matches("[]\n")
                    .count(),
                1
            );
        }
        if case == "capture-out" {
            assert!(String::from_utf8_lossy(&output.stderr).contains("note"));
        }
        if case == "capture-err" {
            assert!(String::from_utf8_lossy(&output.stdout).contains("payload"));
        }
        if case == "struct-err" {
            assert!(String::from_utf8_lossy(&output.stdout).contains("42\n"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn check_case(case: &str) {
    let pty = nix::pty::openpty(None, None).unwrap();
    dup2_stdin(&pty.slave).unwrap();
    let mut shell = Shell::new(Environment::new());
    let mut ctx = dsh_types::Context::new_safe(shell.pid, shell.pgid, true);
    ctx.interactive = true;
    ctx.save_history = false;
    shell
        .lisp_engine
        .borrow()
        .run(r#"(define *post-exec-hooks* (list (lambda (cmd code) (vset "HOOK_STATUS" code))))"#)
        .unwrap();
    let (suffix, broken_stdout, status, captured) = match case {
        "capture-out" | "gates" => ("|>", true, 1, Some("payload")),
        "capture-err" => ("|>", false, 1, Some("payload")),
        "struct-err" => ("|: (+ 40 2) |>", false, 1, Some("42\n")),
        "struct-capture" => ("|: (+ 40 2) |>", true, 1, Some("42\n")),
        "struct-out" => ("|: (+ 40 2)", true, 1, None),
        "diagnostic" => ("|: unknown-stage |>", false, 1, None),
        "upstream" => ("|>", true, 7, Some("payload")),
        "reader" => ("|: from-json", false, 7, None),
        "automatic" | "automatic-builtin" => ("", true, 1, None),
        "automatic-failed" => ("", true, 7, None),
        _ => unreachable!(),
    };
    let exit = if status == 7 { 7 } else { 0 };
    // Explicit readers pass stderr straight to the producer. Keep it silent
    // so the failing diagnostic is the shell's, not a producer SIGPIPE.
    let note = if case == "reader" {
        ""
    } else {
        "printf note >&2"
    };
    // A failed stderr replay must not look like a failed producer with
    // empty stdout: the Lisp stage should still run.
    let body = if case == "struct-err" {
        ""
    } else {
        "printf payload"
    };
    std::fs::write("producer.sh", format!("{body}\n{note}\nexit {exit}\n")).unwrap();
    let out = dup(io::stdout()).unwrap();
    let err = dup(io::stderr()).unwrap();
    let (r, w) = io::pipe().unwrap();
    drop(r);
    enable_raw_mode().unwrap();
    let raw = tcgetattr(&pty.slave).unwrap();
    if broken_stdout {
        dup2_stdout(w).unwrap();
    } else {
        dup2_stderr(w).unwrap();
    }
    if case == "gates" || case.starts_with("automatic") {
        ctx.interactive = false;
        let producer = if case == "automatic-builtin" {
            "task --json --source npm"
        } else {
            "sh producer.sh"
        };
        let result = shell
            .eval_str(
                &mut ctx,
                format!("{producer} {suffix} && echo wrong > skipped || echo $? > finished"),
                false,
            )
            .await;
        dup2_stdout(out).unwrap();
        assert_eq!(result.unwrap(), 0);
        if case == "automatic-builtin" {
            assert_eq!(
                shell
                    .eval_str(&mut ctx, producer.into(), false)
                    .await
                    .unwrap(),
                0
            );
        }
        assert!(!std::path::Path::new("skipped").exists());
        assert_eq!(
            std::fs::read_to_string("finished").unwrap(),
            format!("{status}\n")
        );
        return;
    }
    let result = shell
        .eval_str(&mut ctx, format!("sh producer.sh {suffix}"), false)
        .await;
    dup2_stdout(out).unwrap();
    dup2_stderr(err).unwrap();
    assert_eq!(result.unwrap(), status);
    assert!(is_raw_mode_enabled().unwrap());
    tcflush(&pty.slave, FlushArg::TCIFLUSH).unwrap();
    assert_eq!(tcgetattr(&pty.slave).unwrap(), raw);
    {
        let env = shell.environment.read();
        assert_eq!(env.get_var("?"), Some(status.to_string()));
        assert_eq!(env.get_var("HOOK_STATUS"), Some(status.to_string()));
        assert_eq!(env.get_var("OUT").as_deref(), captured);
        assert_eq!(env.get_var("ERR").as_deref(), captured.map(|_| "note"));
        assert!(env.get_var("OUT[2]").is_none());
    }
    ctx.interactive = false;
    assert_eq!(
        shell
            .eval_str(&mut ctx, "echo $? > finished".into(), false)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        std::fs::read_to_string("finished").unwrap(),
        format!("{status}\n")
    );
}
