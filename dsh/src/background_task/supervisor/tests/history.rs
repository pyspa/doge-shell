use super::*;
use dsh_types::{Context, ExitStatus};
use std::{
    io::{Read, Seek},
    os::fd::AsRawFd,
};

fn cli(shell: &mut Shell, args: &str, success: bool) -> String {
    let mut ctx = Context::new_safe(shell.pid, shell.pgid, true);
    let mut out = tempfile::tempfile().unwrap();
    let err = tempfile::tempfile().unwrap();
    ctx.outfile = out.as_raw_fd();
    ctx.errfile = err.as_raw_fd();
    let argv = format!("chat_task {args}")
        .split_whitespace()
        .map(String::from)
        .collect();
    let result = dsh_builtin::get_command("chat_task").unwrap()(&ctx, argv, shell);
    assert_eq!(
        result,
        ExitStatus::ExitedWith(if success { 0 } else { 1 }),
        "{args}"
    );
    assert_eq!(err.metadata().unwrap().len() == 0, success);
    out.rewind().unwrap();
    let mut text = String::new();
    out.read_to_string(&mut text).unwrap();
    if !success {
        assert!(text.is_empty());
    }
    text
}

fn finished(root: &Path, id: &str) -> TaskHandle {
    let task = handle(root);
    {
        let mut inner = task.shared.inner.lock();
        inner.task = TaskState::new(id.into(), inner.task.scope().clone()).unwrap();
        inner.task.record_usage(1, 42, 12, 1);
        inner.tokens_reported = true;
        inner.task.complete(2);
        inner.completed_ok = Some(true);
    }
    task
}

#[test]
fn current_once_and_session_local() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = Shell::new(Environment::new_isolated());
    shell.background_task = Some(finished(root.path(), "chat-a"));
    for _ in 0..2 {
        let list = cli(&mut shell, "history", true);
        assert_eq!(list.matches("chat-a").count(), 1);
        assert!(list.contains("42"));
    }
    assert_eq!(
        shell.background_task.as_ref().unwrap().take_notices(),
        ["[AI task chat-a] completed"]
    );
    let mut other = Shell::new(Environment::new_isolated());
    assert_eq!(cli(&mut other, "history", true).trim(), "[]");
    cli(&mut other, "output chat-a", false);
}

#[test]
fn stale_arguments_never_change_current_approval() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = Shell::new(Environment::new_isolated());
    let task = handle(&root.path().canonicalize().unwrap());
    let scope = task.shared.inner.lock().task.scope().clone();
    let (op, _) = crate::background_task::normalize_operation(
        "edit",
        &json!({"path":"file","contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&task, op, false);
    let before = task.status()["approval"].clone();
    shell.background_task = Some(finished(root.path(), "chat-a"));
    crate::background_task::replace_task(&mut shell, || Ok(task)).unwrap();
    cli(&mut shell, "output chat-a", true);
    assert_eq!(history(&mut shell).len(), 1);
    assert_eq!(
        shell
            .background_task
            .as_ref()
            .unwrap()
            .completion_task_id()
            .as_deref(),
        Some("test-task")
    );
    for args in [
        "cancel chat-a",
        "restrict read-only chat-a",
        "approve chat-a 1",
        "deny chat-a 1",
        "approve test-task 1 extra",
        "deny test-task 1 extra",
        "status extra",
        "history extra",
        "output test-task extra",
        "output test",
    ] {
        cli(&mut shell, args, false);
    }
    assert_eq!(
        shell.background_task.as_ref().unwrap().status()["approval"],
        before
    );
}

fn history(shell: &mut Shell) -> Vec<Value> {
    serde_json::from_str(&cli(shell, "history", true)).unwrap()
}

#[test]
fn replacement_waits_for_readers_even_on_launch_failure() {
    use crate::background_task::replace_task;
    use std::io::Write;
    let root = tempfile::tempdir().unwrap();
    let mut shell = Shell::new(Environment::new_isolated());
    let mut a = finished(root.path(), "chat-a");
    let shared = a.shared.clone();
    let (send, receive) = std::sync::mpsc::channel();
    let (read, write) = crate::process::io::cloexec_pipe().unwrap();
    a.thread = Some(std::thread::spawn(move || {
        receive.recv().unwrap();
        drain(read.into(), &shared);
    }));
    shell.background_task = Some(a);
    assert!(history(&mut shell).is_empty());
    let mut writer = std::fs::File::from(write);
    writeln!(writer, "credential-value 最後").unwrap();
    drop(writer);
    send.send(()).unwrap();
    let previous = shell.background_task.as_ref().unwrap().shared.clone();
    assert!(
        replace_task(&mut shell, || {
            assert!(!previous.output.lock().bytes.is_empty());
            bail!("mock spawn failure")
        })
        .is_err()
    );
    let tail = cli(&mut shell, "output", true);
    assert!(tail.contains("最後"));
    assert!(!tail.contains("credential-value"));
    assert_eq!(history(&mut shell).len(), 1);
    replace_task(&mut shell, || Ok(handle(root.path()))).unwrap();
    assert_eq!(cli(&mut shell, "output chat-a", true), tail);
    assert_eq!(history(&mut shell).len(), 1);
    assert_eq!(
        cli(&mut shell, "output test-task", true),
        cli(&mut shell, "output", true)
    );
    assert_eq!(
        shell.background_task.as_ref().unwrap().take_notices(),
        ["[AI task chat-a] completed"]
    );
}

#[test]
fn eleventh_result_evicts_oldest_and_preserves_display_flags() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = Shell::new(Environment::new_isolated());
    for i in 0..11 {
        let task = finished(root.path(), &format!("chat-{i}"));
        if i == 8 {
            task.shared.append_output(&vec![b'x'; OUTPUT_LIMIT + 1]);
            task.shared.inner.lock().completed_ok = Some(false);
        }
        if i == 9 {
            task.shared
                .append_output("あ".repeat((OUTPUT_LIMIT - 100) / 3).as_bytes());
            task.shared.append_output(&[b'\r'; 64]);
            task.shared
                .append_output("credential-value 最終行".as_bytes());
        }
        crate::background_task::replace_task(&mut shell, || Ok(task)).unwrap();
    }
    let list = history(&mut shell);
    assert_eq!(list.len(), 10);
    for (index, row) in list.iter().enumerate() {
        assert_eq!(row["task_id"], format!("chat-{}", 10 - index));
        assert_eq!(row["usage"]["tokens"], 42);
        assert_eq!(row["ok"], index != 2);
        assert_eq!(row["output_truncated"], index == 2);
        assert_eq!(row["display_truncated"], index == 1);
        assert!(row.get("output").is_none());
    }
    cli(&mut shell, "output chat-0", false);
    let tail = cli(&mut shell, "output chat-9", true);
    assert!(tail.starts_with("[display truncated]\nあ"));
    assert!(tail.ends_with("最終行\n"));
    assert!(!tail.contains("credential-value"));
    assert!(!tail.contains('\u{fffd}'));
    assert!(tail.len() <= OUTPUT_LIMIT + 1);
}

#[test]
fn measurement_distinguishes_zero_from_missing_on_both_surfaces() {
    let root = tempfile::tempdir().unwrap();
    for (reported, requests, unknown, tokens, expected) in [
        (true, 2, 0, 0, "measured"),
        (true, 2, 1, 17, "partial"),
        (true, 2, 2, 0, "unknown"),
        (false, 0, 0, 0, "unknown"),
        (true, 0, 0, 0, "unknown"),
    ] {
        let mut shell = Shell::new(Environment::new_isolated());
        let task = handle(root.path());
        let (left, right) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut worker = Channel::new(left).unwrap();
        // Both ends must still be connected when Channel validates peer_addr on macOS.
        let parent = Channel::new(right).unwrap();
        if reported {
            let usage = dsh_openai::usage::TokenUsage {
                requests,
                unknown_usage_requests: unknown,
                prompt_tokens: tokens,
                ..Default::default()
            };
            worker
                .send(
                    &crate::background_task::worker::completion_report(true, usage),
                    Duration::from_secs(1),
                )
                .unwrap();
        }
        drop(worker);
        let result = run(
            parent,
            crate::background_task::filtered_snapshot(&shell, &[]),
            &task.shared,
        );
        if reported {
            assert!(result.unwrap());
        } else {
            assert!(result.is_err());
        }
        {
            let mut inner = task.shared.inner.lock();
            inner.task.complete(2);
            inner.completed_ok = Some(reported);
        }
        shell.background_task = Some(task);
        let status: serde_json::Value =
            serde_json::from_str(&cli(&mut shell, "status", true)).unwrap();
        let history: serde_json::Value =
            serde_json::from_str(&cli(&mut shell, "history", true)).unwrap();
        for value in [&status, &history[0]] {
            assert_eq!(value["usage"]["tokens"], tokens);
            assert_eq!(value["token_measurement"], expected);
            assert_eq!(value["requests"], requests);
            assert_eq!(value["unknown_usage_requests"], unknown);
            assert_eq!(value["tokens_reported"], reported);
        }
    }
}
