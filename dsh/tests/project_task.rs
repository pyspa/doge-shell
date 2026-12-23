use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn task_never_changes_into_a_lossy_project_path() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join(OsStr::from_bytes(b"work\xff"));
    if let Err(err) = fs::create_dir(&original) {
        // APFS can reject non-UTF-8 directory names.
        assert!(
            matches!(err.raw_os_error(), Some(libc::EILSEQ | libc::EINVAL)),
            "{err}"
        );
        return;
    }
    let other = dir.path().join("work\u{fffd}");
    fs::create_dir(&other).unwrap();
    for project in [&original, &other] {
        fs::write(
            project.join("package.json"),
            r#"{"scripts":{"test":"unused"}}"#,
        )
        .unwrap();
    }
    let runner = dir.path().join("npm");
    fs::write(&runner, "#!/bin/sh\npwd > ran\n").unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |cwd: &std::path::Path, script: &str| {
        Command::new(env!("CARGO_BIN_EXE_dogesh"))
            .env_clear()
            .current_dir(cwd)
            .env("HOME", dir.path())
            .env("PATH", format!("{}:/bin:/usr/bin", dir.path().display()))
            .args(["-c", script])
            .output()
            .unwrap()
    };
    for script in ["task npm:test", "task --source npm --json"] {
        let output = run(&original, script);
        assert!(!other.join("ran").exists(), "ran in the wrong project");
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("non-UTF-8"));
        assert!(output.stdout.is_empty());
    }
    assert!(run(&other, "task npm:test").status.success());
    assert!(other.join("ran").exists());
}

#[test]
fn task_preserves_arguments_and_child_status() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{"scripts":{"test":"unused"}}"#,
    )
    .unwrap();
    let runner = dir.path().join("npm");
    fs::write(&runner, "#!/bin/sh\nprintf '<%s>' \"$@\" > args\nexit 42\n").unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_dogesh"))
        .env_clear()
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("PATH", format!("{}:/bin:/usr/bin", dir.path().display()))
        .args(["-c", "task npm:test -- -- '' 'two words'"])
        .output()
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("args")).unwrap(),
        "<run><test><--><><two words>"
    );
    assert_eq!(output.status.code(), Some(42), "{output:?}");
}

#[test]
fn go_tasks_use_nearest_module_and_forward_flags() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let child = root.join("child");
    let cwd = child.join("pkg");
    fs::create_dir_all(&cwd).unwrap();
    fs::create_dir(root.join("other")).unwrap();
    for path in [&root, &child, &root.join("other")] {
        fs::write(path.join("go.mod"), "module example").unwrap();
    }
    let runner = root.join("go");
    fs::write(
        &runner,
        "#!/bin/sh\npwd > ran\nprintf '<%s>' \"$@\" >> ran\nexit 42\n",
    )
    .unwrap();
    fs::set_permissions(&runner, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |line: &str| {
        Command::new(env!("CARGO_BIN_EXE_dogesh"))
            .env_clear()
            .current_dir(&cwd)
            .env("HOME", &root)
            .env("PATH", format!("{}:/bin:/usr/bin", root.display()))
            .args(["-c", line])
            .output()
            .unwrap()
    };
    for line in ["task --list", "task --json --source go"] {
        let output = run(line);
        assert!(output.status.success());
        for id in ["go:test", "go:vet", "go:build"] {
            assert!(String::from_utf8_lossy(&output.stdout).contains(id));
        }
    }
    assert!(!child.join("ran").exists());
    assert_eq!(run("task --source go test").status.code(), Some(42));
    assert_eq!(run("task go:test -- -race").status.code(), Some(42));
    assert_eq!(
        fs::read_to_string(child.join("ran")).unwrap(),
        format!("{}\n<test><-race><./...>", child.display())
    );
    assert!(!root.join("ran").exists() && !root.join("other/ran").exists());
}
