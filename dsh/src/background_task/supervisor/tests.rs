use super::*;
mod history;
fn handle(root: &Path) -> TaskHandle {
    let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    let scope = TaskScope {
        profile: Profile::WorkspaceEdit,
        cwd: root.into(),
        read_roots: vec![root.into()],
        write_roots: vec![root.into()],
        environment_names: vec![],
        network_hosts: vec![],
        sandbox_verified: false,
        budget: dsh_types::background_task::BudgetLimits {
            time_ms: 10_000,
            tool_calls: 100,
            tokens: 1000,
            output_bytes: 2_000_000,
        },
    };
    TaskHandle {
        shared: Shared::new(
            TaskState::new("test-task".into(), scope).unwrap(),
            socket,
            None,
            vec!["credential-value".into()],
        ),
        thread: None,
    }
}
fn admit(handle: &TaskHandle, tool: &str, path: &Path, preimage: Option<&str>) -> Operation {
    let operation = Operation {
        tool: tool.into(),
        args: json!({"path":path}),
        canonical_targets: vec![path.into()],
        preimage_digest: preimage.map(String::from),
        content_digest: Some("new".into()),
    };
    admit_operation(handle, operation.clone());
    operation
}
fn admit_operation(handle: &TaskHandle, operation: Operation) {
    let mut inner = handle.shared.inner.lock();
    inner.admitted = Some(Admitted {
        name: operation.tool.clone(),
        arguments: operation.args.to_string(),
        operation: operation.clone(),
        epoch: inner.task.generation(),
        approved: false,
    });
}

#[test]
fn native_admission_matches_arguments_targets_and_current_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let path = root.join("file");
    let operation = admit(&handle, "read_file", &path, None);
    let context = LocalContext {
        shared: handle.shared.clone(),
    };
    assert!(context.permits_tool(
        "read_file",
        &serde_json::to_string_pretty(&operation.args).unwrap()
    ));
    assert!(!context.permits_tool("execute", &operation.args.to_string()));
    assert!(!context.permits_tool("read_file", &json!({"path":root.join("other")}).to_string()));
    assert!(context.read_authorized(&path));
    assert!(!context.write_authorized(&path));
    handle.restrict_read_only().unwrap();
    assert!(!context.permits_tool("read_file", &operation.args.to_string()));
    assert!(!context.read_authorized(&path));
}

#[test]
fn write_admission_rechecks_preimage_and_continued_absence() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let path = root.join("file");
    std::fs::write(&path, "before").unwrap();
    // Exercise real normalization as part of the admission boundary instead
    // of maintaining a second preimage-only helper test.
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (operation, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":path,"contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    admit_operation(&handle, operation.clone());
    let context = LocalContext {
        shared: handle.shared.clone(),
    };
    assert!(context.write_authorized(&path));
    std::fs::write(&path, "external edit").unwrap();
    assert_ne!(
        super::super::revalidate_operation(&operation, &scope).unwrap(),
        operation
    );
    assert!(!context.write_authorized(&path));
    std::fs::remove_file(&path).unwrap();
    admit(&handle, "edit", &path, None);
    assert!(context.write_authorized(&path));
    std::fs::write(&path, "new external file").unwrap();
    assert!(!context.write_authorized(&path));
}

#[test]
fn native_io_rejects_aba_bytes_despite_restored_preimage_and_valid_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let path = root.join("file");
    std::fs::write(&path, "approved A").unwrap();
    let context = LocalContext {
        shared: handle.shared.clone(),
    };

    admit(&handle, "read_file", &path, Some("approved A"));
    std::fs::write(&path, "unapproved B").unwrap();
    let actual_read = dsh_builtin::agent::files::read(&path).unwrap();
    std::fs::write(&path, "approved A").unwrap();
    assert!(context.read_authorized(&path));
    assert!(!context.read_result_authorized(&path, &actual_read));
    assert!(context.read_result_authorized(&path, "approved A"));
    assert!(!context.read_result_authorized(&root.join("other"), "approved A"));

    admit(&handle, "str_replace", &path, Some("approved A"));
    // A fresh preimage check succeeds after A->B->A, but cannot authorize
    // an update derived from bytes B that the tool read in between.
    assert!(context.write_authorized(&path));
    assert!(!context.read_result_authorized(&path, &actual_read));
    assert!(!context.write_contents_authorized(&path, "update derived from B"));
    assert!(context.write_contents_authorized(&path, "new"));
    handle.restrict_read_only().unwrap();
    assert!(!context.read_result_authorized(&path, "approved A"));
    assert!(!context.write_contents_authorized(&path, "new"));
}

#[test]
fn guidance_approval_is_consumed_once_and_output_is_bounded_and_masked() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let operation = Operation {
        tool: "read_file".into(),
        args: json!({"guidance_trust":"Read these project instructions?"}),
        canonical_targets: vec![root],
        preimage_digest: None,
        content_digest: None,
    };
    for (task_id, succeeds) in [("test-task", true)] {
        let shared = handle.shared.clone();
        let operation = operation.clone();
        let waiter = std::thread::spawn(move || await_approval(&shared, operation, true));
        let id = {
            let mut inner = handle.shared.inner.lock();
            while inner.pending.is_none() {
                assert!(
                    !handle
                        .shared
                        .changed
                        .wait_for(&mut inner, Duration::from_secs(2))
                        .timed_out(),
                    "approval was not published"
                );
            }
            inner.pending.as_ref().unwrap().request.request_id
        };
        assert!(!handle.status().to_string().contains("credential-value"));
        assert!(handle.approve("another-task", id, true).is_err());
        assert!(handle.shared.inner.lock().pending.is_some());
        assert_eq!(handle.approve(task_id, id, true).is_ok(), succeeds);
        assert_eq!(waiter.join().unwrap().is_ok(), succeeds);
        assert!(handle.approve("test-task", id, true).is_err());
    }
    handle.shared.append_output(&vec![b'x'; OUTPUT_LIMIT + 1]);
    assert_eq!(handle.status()["output_truncated"], true);
    handle
        .shared
        .append_output("\nTOKEN=credential-value\n\x1b[0m最後のエラー\n".as_bytes());
    let output = handle.output();
    assert!(output.len() <= OUTPUT_LIMIT);
    assert!(!output.contains("credential-value"));
    assert!(!output.contains('\x1b'));
    assert!(output.ends_with("\\u{1b}[0m最後のエラー\n"));
    assert_eq!(handle.status()["output_truncated"], true);
}

#[test]
fn retained_output_reports_only_discarded_bytes_per_task() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let task = handle(&root);
    let full = "x".repeat(OUTPUT_LIMIT);
    task.shared.append_output(full.as_bytes());
    assert_eq!(task.status()["output_truncated"], false);
    assert_eq!(task.output(), full);
    task.shared.append_output(b"!");
    for _ in 0..2 {
        assert_eq!(task.status()["output_truncated"], true);
        let output = task.output();
        assert_eq!(output.len(), OUTPUT_LIMIT);
        assert!(output.ends_with('!'));
    }
    task.shared.append_output(b"");
    assert_eq!(task.status()["output_truncated"], true);

    let next = handle(&root);
    assert_eq!(next.status()["output_truncated"], false);
    next.shared.append_output(b"old");
    next.shared.append_output(full.as_bytes());
    assert_eq!(next.status()["output_truncated"], true);
    assert_eq!(next.output(), full);
}

#[test]
fn display_only_truncation_keeps_the_masked_utf8_tail() {
    let dir = tempfile::tempdir().unwrap();
    let task = handle(&dir.path().canonicalize().unwrap());
    let tail = "\ncredential-value\nAPI_KEY=SYNTHETIC_SECRET_42\n\x1b[31m最終エラー\n";
    task.shared
        .append_output("あ".repeat((OUTPUT_LIMIT - tail.len() - 64) / 3).as_bytes());
    task.shared.append_output(&[b'\r'; 64]);
    task.shared.append_output(tail.as_bytes());
    let output = task.output();
    assert!(output.len() <= OUTPUT_LIMIT);
    assert!(output.ends_with("\\u{1b}[31m最終エラー\n"));
    assert!(output.starts_with("[display truncated]\nあ"));
    assert!(!output.contains(['\r', '\x1b', '\u{fffd}']));
    assert!(!output.contains("credential-value"));
    assert!(!output.contains("SYNTHETIC_SECRET_42"));
    assert_eq!(task.output(), output);
    assert_eq!(task.status()["output_truncated"], false);
}

#[test]
fn disconnected_approval_revokes_authority_and_stops_only_owned_children() {
    use std::process::Command;
    for guidance in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut handle = handle(&root);
        let (socket, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        // The task owns this PID's wait; the test never calls Child::wait on it.
        #[expect(
            clippy::zombie_processes,
            reason = "Shared::reap owns the sole wait for this worker PID"
        )]
        let worker = Command::new("sleep").arg("60").spawn().unwrap();
        let shared = Arc::get_mut(&mut handle.shared).unwrap();
        shared.shutdown = socket;
        *shared.process.lock() = Some(nix::unistd::Pid::from_raw(worker.id() as i32));
        let mut unrelated = Command::new("sleep").arg("60").spawn().unwrap();
        let mut command = Command::new("sleep");
        command.arg("60");
        handle
            .shared
            .jobs
            .lock()
            .start(command, Duration::from_secs(60), None)
            .unwrap();
        let operation = admit(&handle, "edit", &root.join("file"), None);
        let shared = handle.shared.clone();
        let (finished, receive) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            finished
                .send(await_approval(&shared, operation, guidance))
                .unwrap();
        });
        let id = {
            let mut inner = handle.shared.inner.lock();
            while inner.pending.is_none() {
                assert!(
                    !handle
                        .shared
                        .changed
                        .wait_for(&mut inner, Duration::from_secs(2))
                        .timed_out()
                );
            }
            inner.pending.as_ref().unwrap().request.request_id
        };
        let mut peer = Some(peer);
        if guidance {
            peer.as_ref().unwrap().shutdown(Shutdown::Write).unwrap();
        } else {
            drop(peer.take());
        }
        assert!(
            receive
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .is_err()
        );
        waiter.join().unwrap();
        assert!(handle.approve("test-task", id, true).is_err());
        let inner = handle.shared.inner.lock();
        assert_eq!(inner.task.status(), TaskStatus::Cancelled);
        assert!(inner.pending.is_none() && inner.admitted.is_none());
        drop(inner);
        assert!(!handle.shared.jobs.lock().has_running());
        assert!(unrelated.try_wait().unwrap().is_none());
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
        handle.shared.reap();
    }
}

#[test]
fn owned_job_wait_honors_exit_and_does_not_hold_the_jobs_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let mut command = std::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg("while [ ! -e release ]; do sleep 0.01; done")
        .current_dir(&root)
        .env("PATH", "/usr/bin:/bin");
    let id = handle
        .shared
        .jobs
        .lock()
        .start(command, Duration::from_secs(5), None)
        .unwrap();
    let shared = handle.shared.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        tx.send(owned_job(
            "job_status",
            &json!({"job_id":id,"wait_ms":60000}).to_string(),
            &shared,
        ))
        .unwrap()
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(80)).is_err(),
        "wait must not immediately return running"
    );
    assert!(handle.shared.jobs.lock().has_running());
    std::fs::write(root.join("release"), "").unwrap();
    let result: Value =
        serde_json::from_str(&rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap()).unwrap();
    assert_eq!(result["status"], "exited");
    waiter.join().unwrap();
}

#[test]
fn owned_job_wait_is_interrupted_by_cancellation_and_task_deadline() {
    for timeout in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let start_ready = |task: &TaskHandle| {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .arg("-c")
                .arg("printf ready; while [ ! -e release ]; do sleep 0.01; done")
                .current_dir(&root)
                .env("PATH", "/usr/bin:/bin");
            let jobs = &task.shared.jobs;
            let id = jobs
                .lock()
                .start(command, Duration::from_secs(30), None)
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            while jobs.lock().snapshot(&id, 0, 64).unwrap()["stdout"] != "ready" {
                assert!(Instant::now() < deadline, "job did not start");
                std::thread::sleep(Duration::from_millis(5));
            }
            id
        };
        let other = handle(&root);
        let other_id = timeout.then(|| start_ready(&other));
        let mut handle = handle(&root);
        let id = start_ready(&handle);
        if timeout {
            let mut scope = handle.shared.inner.lock().task.scope().clone();
            scope.budget.time_ms = handle.shared.elapsed() + 30;
            handle
                .shared
                .inner
                .lock()
                .task
                .restrict_scope(scope, 0)
                .unwrap();
        }
        let shared = handle.shared.clone();
        let args = json!({"job_id":id,"wait_ms":60000}).to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            // Use the supervisor's teardown on return from an expired wait.
            let guard = timeout.then(|| WorkerGuard(shared.clone()));
            let result = owned_job("job_status", &args, &shared);
            drop(guard);
            tx.send(result).unwrap()
        });
        if !timeout {
            handle.cancel();
        }
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap().is_err());
        waiter.join().unwrap();
        if let Some(other_id) = other_id {
            assert_eq!(handle.status()["state"], "timed_out");
            let stopped = handle.shared.jobs.lock().snapshot(&id, 0, 64).unwrap();
            assert_eq!(stopped["status"], "cancelled");
            assert_eq!(stopped["stdout_complete"], true);
            assert_eq!(stopped["stderr_complete"], true);
            assert!(other.shared.jobs.lock().has_running());
            std::fs::write(root.join("release"), "").unwrap();
            let args = json!({"job_id": other_id, "wait_ms": 2000}).to_string();
            let result = owned_job("job_status", &args, &other.shared).unwrap();
            let result: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(result["exit_code"], 0);
        }
    }
}

// Publish real pending state, without mocking the task permission engine.
fn pending_preview(handle: &TaskHandle, operation: Operation, guidance: bool) {
    let mut inner = handle.shared.inner.lock();
    inner.task.deny_approval();
    inner.pending = None;
    let request = inner.task.request_manual_approval(operation, 0).unwrap();
    inner.pending = Some(Pending {
        request,
        guidance,
        decision: None,
    });
}

#[test]
fn preview_response_is_one_shot_and_stale_ui_does_not_change_new_request() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (op, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":"file", "contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&handle, op.clone(), false);
    let old = handle.approval_preview().unwrap();
    pending_preview(&handle, op.clone(), false);
    assert!(handle.respond_preview(&old, true).is_err());
    assert!(
        handle
            .shared
            .inner
            .lock()
            .pending
            .as_ref()
            .unwrap()
            .decision
            .is_none()
    );
    let current = handle.approval_preview().unwrap();
    handle.respond_preview(&current, true).unwrap();
    assert_eq!(
        handle
            .shared
            .inner
            .lock()
            .pending
            .as_ref()
            .unwrap()
            .decision,
        Some(true)
    );
    assert!(handle.respond_preview(&current, true).is_err());
    pending_preview(&handle, op, false);
    let changed = handle.approval_preview().unwrap();
    std::fs::write(root.join("file"), "created externally").unwrap();
    assert!(handle.respond_preview(&changed, true).is_err());
    assert!(handle.shared.inner.lock().pending.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("file")).unwrap(),
        "created externally"
    );
}

#[test]
fn incomplete_preview_cannot_approve_but_can_deny() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut handle = handle(&root);
    Arc::get_mut(&mut handle.shared)
        .unwrap()
        .secrets
        .push("xy".into());
    for (guidance, path, content) in [
        (true, root.clone(), "g".repeat(2049)),
        (true, root.join("p".repeat(513)), "short".into()),
        (false, root.join("file"), "xy".repeat(300)),
    ] {
        let operation = Operation {
            tool: if guidance { "read_file" } else { "edit" }.into(),
            args: if guidance {
                json!({"guidance_trust":content})
            } else {
                json!({"path":path,"contents":content})
            },
            canonical_targets: vec![path],
            preimage_digest: None,
            content_digest: if guidance { None } else { Some(content) },
        };
        pending_preview(&handle, operation, guidance);
        let preview = handle.approval_preview().unwrap();
        assert!(!preview.complete);
        assert!(!preview.display.to_string().contains("credential-value"));
        assert!(handle.respond_preview(&preview, true).is_err());
        handle.respond_preview(&preview, false).unwrap();
        assert_eq!(
            handle
                .shared
                .inner
                .lock()
                .pending
                .as_ref()
                .unwrap()
                .decision,
            Some(false)
        );
    }
}

#[test]
fn preview_expires_when_scope_changes_without_recording_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (op, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":"file", "contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&handle, op, false);
    let preview = handle.approval_preview().unwrap();
    handle.restrict_read_only().unwrap();
    assert!(handle.respond_preview(&preview, true).is_err());
    assert!(handle.shared.inner.lock().pending.is_none());
}

#[test]
fn hidden_preview_cannot_be_approved_through_cli_or_menu() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut handle = handle(&root);
    Arc::get_mut(&mut handle.shared).unwrap().secrets = vec!["TOKEN".into()];
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (op, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":"file", "contents":"TOKEN=private-dummy-value"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&handle, op, false);
    let preview = handle.approval_preview().unwrap();
    assert!(!preview.display.to_string().contains("private-dummy-value"));
    assert!(!preview.complete);
    let id = preview.display["request_id"].as_u64().unwrap();
    assert!(handle.respond_preview(&preview, true).is_err());
    assert!(handle.approve("test-task", id, true).is_err());
    assert!(
        handle
            .shared
            .inner
            .lock()
            .pending
            .as_ref()
            .unwrap()
            .decision
            .is_none()
    );
    handle.approve("test-task", id, false).unwrap();
}

#[test]
fn escaped_target_remains_distinct_and_bound_to_the_real_operation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let scope = handle.shared.inner.lock().task.scope().clone();
    for name in [
        "safe\u{8}.txt",
        "safe\u{202e}.txt",
        "safe\\u{8}.txt",
        "safe\n.txt",
        "safe\u{85}.txt",
    ] {
        let (op, _) = super::super::normalize_operation(
            "edit",
            &json!({"path":name, "contents":"new"}).to_string(),
            &scope,
        )
        .unwrap();
        pending_preview(&handle, op, false);
        let preview = handle.approval_preview().unwrap();
        let shown = preview.display["targets"][0].as_str().unwrap();
        assert!(!shown.chars().any(|ch| ch.is_control() || ch == '\u{202e}'));
        assert!(shown.contains('\\'), "{shown}");
        assert!(preview.complete, "lossless escaping permits review");
        handle.respond_preview(&preview, true).unwrap();
        assert_eq!(
            handle
                .shared
                .inner
                .lock()
                .pending
                .as_ref()
                .unwrap()
                .decision,
            Some(true)
        );
    }
}

#[test]
fn completion_snapshot_is_read_only_and_omits_answered_requests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    assert!(handle.completion_task_id().is_none());
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (operation, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":"file","contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&handle, operation, false);
    let request = handle
        .shared
        .inner
        .lock()
        .pending
        .as_ref()
        .unwrap()
        .request
        .clone();
    for _ in 0..2 {
        assert_eq!(handle.completion_task_id().as_deref(), Some("test-task"));
        let inner = handle.shared.inner.lock();
        assert_eq!(inner.task.pending(), Some(&request));
        assert!(inner.pending.as_ref().unwrap().decision.is_none());
    }
    handle
        .approve("test-task", request.request_id, false)
        .unwrap();
    assert!(handle.completion_task_id().is_none());
    assert_eq!(
        handle
            .shared
            .inner
            .lock()
            .pending
            .as_ref()
            .unwrap()
            .decision,
        Some(false)
    );
}

#[test]
fn wrong_cli_answer_never_changes_current_request_or_recorded_decision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let handle = handle(&root);
    let scope = handle.shared.inner.lock().task.scope().clone();
    let (op, _) = super::super::normalize_operation(
        "edit",
        &json!({"path":"file", "contents":"new"}).to_string(),
        &scope,
    )
    .unwrap();
    pending_preview(&handle, op, false);
    let original = handle
        .shared
        .inner
        .lock()
        .pending
        .as_ref()
        .unwrap()
        .request
        .clone();
    for (task, id) in [
        ("wrong-task", original.request_id),
        ("test-task", original.request_id + 1),
    ] {
        assert!(handle.approve(task, id, true).is_err());
        let inner = handle.shared.inner.lock();
        assert_eq!(inner.task.pending(), Some(&original));
        assert!(inner.pending.as_ref().unwrap().decision.is_none());
    }
    handle
        .approve("test-task", original.request_id, true)
        .unwrap();
    assert!(
        handle
            .approve("test-task", original.request_id, false)
            .is_err()
    );
    assert_eq!(
        handle
            .shared
            .inner
            .lock()
            .pending
            .as_ref()
            .unwrap()
            .decision,
        Some(true)
    );
}

#[test]
fn approval_limits_apply_after_lossless_escape_and_identical_masks_still_block() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut handle = handle(&root);
    Arc::get_mut(&mut handle.shared).unwrap().secrets = vec!["***".into()];
    for (text, complete) in [
        ("x".repeat(2047), true),
        ("x".repeat(2048), true),
        ("x".repeat(2049), false),
        (format!("{}\u{202e}", "x".repeat(2040)), true),
        (format!("{}\u{202e}", "x".repeat(2041)), false),
        ("***".into(), false),
    ] {
        let op = Operation {
            tool: "execute".into(),
            args: json!({"command":text}),
            canonical_targets: vec![root.clone()],
            preimage_digest: None,
            content_digest: None,
        };
        pending_preview(&handle, op, false);
        let preview = handle.approval_preview().unwrap();
        assert_eq!(preview.complete, complete);
        if !complete {
            let id = preview.display["request_id"].as_u64().unwrap();
            assert!(handle.approve("test-task", id, true).is_err());
            assert!(
                handle
                    .shared
                    .inner
                    .lock()
                    .pending
                    .as_ref()
                    .unwrap()
                    .decision
                    .is_none()
            );
        }
    }
}

#[test]
fn task_notices_deduplicate_outcomes_and_preserve_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let old = handle(dir.path());
    assert!(old.take_notices().is_empty());
    {
        let mut inner = old.shared.inner.lock();
        inner.task.complete(1);
        inner.completed_ok = Some(true);
    }
    let next = handle(dir.path());
    next.inherit_notices(&old);
    assert_eq!(next.take_notices(), ["[AI task test-task] completed"]);
    assert!(next.take_notices().is_empty());
    assert!(old.take_notices().is_empty());
}

#[test]
fn task_notices_observe_distinct_pending_identity_without_exposing_operation() {
    let dir = tempfile::tempdir().unwrap();
    let task = handle(dir.path());
    let operation = Operation {
        tool: "execute".into(),
        args: json!({"command":"credential-value"}),
        canonical_targets: vec![dir.path().into()],
        preimage_digest: None,
        content_digest: None,
    };
    for _ in 0..2 {
        {
            let mut inner = task.shared.inner.lock();
            let request = inner
                .task
                .request_manual_approval(operation.clone(), 0)
                .unwrap();
            inner.pending = Some(Pending {
                request,
                guidance: false,
                decision: None,
            });
        }
        assert_eq!(
            task.take_notices(),
            ["[AI task test-task] approval_waiting"]
        );
        assert!(task.take_notices().is_empty());
        let mut inner = task.shared.inner.lock();
        assert!(inner.task.pending().is_some());
        assert!(inner.pending.as_ref().unwrap().decision.is_none());
        inner.task.deny_approval();
        inner.pending = None;
    }
    // An answered request is obsolete, even if the worker has not consumed it.
    let mut inner = task.shared.inner.lock();
    let request = inner.task.request_manual_approval(operation, 0).unwrap();
    inner.pending = Some(Pending {
        request,
        guidance: false,
        decision: Some(false),
    });
    drop(inner);
    assert!(task.take_notices().is_empty());
}

#[test]
fn task_notices_terminal_failure_states_and_explicit_cancel() {
    let dir = tempfile::tempdir().unwrap();
    for mode in 0..5 {
        let mut task = handle(dir.path());
        {
            let mut inner = task.shared.inner.lock();
            match mode {
                0 => {
                    inner.task.complete(1);
                    inner.completed_ok = Some(false);
                }
                1 => inner.task.check_deadline(10_000),
                2 => inner.task.record_usage(100, 0, 0, 0),
                _ => {}
            }
        }
        if mode == 3 {
            // The real abnormal-exit guard produces a failure observation.
            drop(WorkerGuard(task.shared.clone()));
        } else if mode == 4 {
            task.cancel();
            // Worker teardown may still report false after explicit cancel.
            task.shared.inner.lock().completed_ok = Some(false);
            assert!(task.take_notices().is_empty());
            continue;
        }
        let expected = match mode {
            1 => "[AI task test-task] failed (timed_out)",
            2 => "[AI task test-task] failed (budget_exhausted)",
            _ => "[AI task test-task] failed",
        };
        assert_eq!(task.take_notices(), [expected]);
        assert!(task.take_notices().is_empty());
    }
}

#[test]
fn task_notices_retired_queue_is_bounded_without_crowding_out_current_safety() {
    let dir = tempfile::tempdir().unwrap();
    let mut current = handle(dir.path());
    for _ in 0..40 {
        {
            let mut inner = current.shared.inner.lock();
            inner.task.complete(0);
            inner.completed_ok = Some(true);
        }
        let next = handle(dir.path());
        next.inherit_notices(&current);
        current = next;
    }
    let operation = Operation {
        tool: "execute".into(),
        args: json!({"command":"credential-value"}),
        canonical_targets: vec![dir.path().into()],
        preimage_digest: None,
        content_digest: None,
    };
    pending_preview(&current, operation, false);
    let lines = current.take_notices();
    assert_eq!(lines.len(), 33);
    assert_eq!(
        lines.last().unwrap(),
        "[AI task test-task] approval_waiting"
    );
    assert!(current.shared.inner.lock().task.pending().is_some());
    assert!(current.take_notices().is_empty());
}

#[tokio::test]
async fn task_notices_renderer_preserves_wrapped_unicode_input_and_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let task = handle(dir.path());
    {
        let mut inner = task.shared.inner.lock();
        inner.task.complete(0);
        inner.completed_ok = Some(true);
    }
    let mut shell = Shell::new(Environment::new_isolated());
    shell.background_task = Some(task);
    let mut repl = crate::repl::Repl::new(&mut shell);
    repl.input
        .reset("printf 日本語🙂\nkeep this input unchanged".into());
    repl.input.move_to_begin();
    let cursor = repl.input.cursor();
    let mut output = Vec::new();
    // Unsized/nonterminal renderers do not consume the pending notice.
    repl.terminal_ui.columns = 0;
    repl.print_task_notices(&mut output);
    assert!(output.is_empty());
    repl.terminal_ui.columns = 20;
    repl.terminal_ui.prompt_mark_cache = "> ".into();
    repl.terminal_ui.prompt_mark_width = 2;
    repl.print_task_notices(&mut output);
    assert_eq!(
        repl.input.as_str(),
        "printf 日本語🙂\nkeep this input unchanged"
    );
    assert_eq!(repl.input.cursor(), cursor);
    let rendered = String::from_utf8(output.clone()).unwrap();
    assert_eq!(rendered.matches("[AI task test-task] completed").count(), 1);
    assert!(!rendered.contains("\x1b]133;A"));
    assert!(rendered.contains("日本語🙂"));
    assert!(!rendered.contains("credential-value"));
    output.clear();
    repl.print_task_notices(&mut output);
    assert!(output.is_empty());
}
