mod common;

use std::time::Duration;

#[test]
fn pipe_input_joins_a_final_backslash_newline_at_eof() {
    let output = common::run_dsh_with_input(
        [] as [&str; 0],
        Some(b"printf '%s' final\\\n"),
        Duration::from_secs(5),
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"final");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn command_startup_checks_inherited_pwd_before_exporting_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let work = root.join("work");
    let link = root.join("link");
    std::fs::create_dir(&work).unwrap();
    std::os::unix::fs::symlink(&work, &link).unwrap();
    let output = common::run_dsh(
        [
            "-c",
            r#"cd "$1/work" || exit 1
PWD="$1" "$0" --no-config -c 'echo "$PWD"; printenv PWD'
PWD=. "$0" --no-config -c 'echo "$PWD"; printenv PWD'
unset PWD
"$0" --no-config -c 'echo "$PWD"; printenv PWD'
PWD="$1/link" "$0" --no-config -c 'echo "$PWD"; printenv PWD'"#,
            env!("CARGO_BIN_EXE_dogesh"),
            root.to_str().unwrap(),
        ],
        Duration::from_secs(10),
    );
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let expected = [&work, &work, &work, &link]
        .map(|path| format!("{0}\n{0}\n", path.display()))
        .concat();
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}

#[test]
fn command_mode_exits_without_waiting_for_interactive_prewarm() {
    let output = common::run_dsh(["-c", "true"], Duration::from_secs(2));
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn lisp_mode_exits_after_printing_result() {
    let output = common::run_dsh(["-l", "(+ 1 2)"], Duration::from_secs(2));
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "3");
}

#[test]
fn directory_links_never_navigate_to_a_lossy_name() {
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join(OsStr::from_bytes(b"work\xff"));
    if let Err(err) = std::fs::create_dir(&target) {
        // Some filesystems, including APFS, reject non-UTF-8 names.
        assert!(
            matches!(err.raw_os_error(), Some(libc::EILSEQ | libc::EINVAL)),
            "{err}"
        );
        return;
    }
    let other = dir.path().join("work\u{fffd}");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("tag"), "other\n").unwrap();
    symlink(&target, dir.path().join("link")).unwrap();
    symlink(&other, dir.path().join("valid")).unwrap();
    for attempt in [
        "cd link",
        "pushd link",
        "./link",
        "cd \"$ROOT/link\"",
        "pushd \"$ROOT/link\"",
        "HOME=\"$ROOT/link\"; cd",
        "OLDPWD=\"$ROOT/link\"; SAVED=$OLDPWD; cd -",
    ] {
        let result = common::run_command(&format!(
            r#"cd '{}' || exit 1
ROOT=$(pwd); SAVED=$OLDPWD; dirs -v > before
{attempt} > /dev/null && echo unexpected
test "$ROOT" = "$(pwd)" && test "$SAVED" = "$OLDPWD" && dirs -v > after && cmp before after && echo preserved
cd "$ROOT/valid" || exit 1
cat tag
dirs -v > "$ROOT/stack"
pushd "$ROOT/link" > /dev/null && echo unexpected
dirs -v > "$ROOT/after" && cmp "$ROOT/stack" "$ROOT/after" && echo unchanged"#,
            dir.path().display()
        ));
        assert_eq!(
            result.stdout, b"preserved\nother\nunchanged\n",
            "{attempt}: {result:?}"
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("non-UTF-8"),
            "{attempt}: {result:?}"
        );
    }
}

#[test]
fn command_mode_preserves_notebook_setup() {
    let notebook = tempfile::NamedTempFile::new().expect("create notebook path");
    let notebook_path = notebook.path().display().to_string();
    let output = common::run_dsh(
        ["--notebook", notebook_path.as_str(), "-c", "true"],
        Duration::from_secs(2),
    );

    assert!(output.status.success(), "dsh command failed: {output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Notebook Mode Active."),
        "combined command/notebook mode skipped notebook setup: {output:?}"
    );
}

#[test]
fn notebook_replay_keeps_trailing_space_in_redirect_target() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("book.md");
    let target = dir.path().join("note\u{3000}");
    let other = dir.path().join("note");
    std::fs::write(&other, "keep").unwrap();
    let command = format!("cd '{}'; echo saved > note\u{3000}", dir.path().display());
    let output = common::run_dsh(
        ["--notebook", book.to_str().unwrap(), "-c", &command],
        Duration::from_secs(5),
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "saved\n");

    std::fs::write(&target, "before replay").unwrap();
    std::fs::write(dir.path().join("answers"), "y\n").unwrap();
    let replay = common::run_command(&format!(
        "cd '{}'; notebook-play book.md < answers",
        dir.path().display()
    ));
    assert!(replay.status.success(), "{replay:?}");
    assert_eq!(std::fs::read_to_string(other).unwrap(), "keep");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "saved\n");
}

#[test]
fn lisp_mode_preserves_notebook_setup() {
    let notebook = tempfile::NamedTempFile::new().expect("create notebook path");
    let notebook_path = notebook.path().display().to_string();
    let output = common::run_dsh(
        ["--notebook", notebook_path.as_str(), "-l", "(+ 1 2)"],
        Duration::from_secs(2),
    );

    assert!(output.status.success(), "dsh lisp failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Notebook Mode Active."));
    assert!(stdout.lines().any(|line| line.trim() == "3"));
}

#[test]
fn timeout_kills_descendants_that_hold_output_pipes() {
    let started = std::time::Instant::now();
    let result = std::panic::catch_unwind(|| {
        common::run_dsh(["-c", "/bin/sleep 30"], Duration::from_millis(100))
    });

    assert!(result.is_err(), "expected the helper to report a timeout");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "timeout handling waited for a descendant process"
    );
}

#[test]
fn notebook_play_runs_confirmed_scripts_with_the_callers_streams() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("book.md"),
        "> ```sh\n> exit 19\n> ```\n\n```bash\nwords=(first \"$LABEL\")\nif read -r text; then\n  printf '%s: %s\\n' \"${words[1]}\" \"$text\"\nfi\n```\n\n~~~sh\nprintf 'from sh\\n' >&2\nexit 23\n~~~\n\n```\ntouch unexpected\n```\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("answers"), "y\nblock input\n\ny\n").unwrap();
    let command = format!(
        "cd '{}'; export LABEL=recorded; notebook-play book.md < answers > replay.out 2> replay.err",
        dir.path().display()
    );
    let output = common::run_command(&command);
    assert_eq!(output.status.code(), Some(23), "{output:?}");
    let stdout = std::fs::read_to_string(dir.path().join("replay.out")).unwrap();
    assert!(
        stdout.lines().any(|line| line == "recorded: block input"),
        "{stdout:?}"
    );
    let stderr = std::fs::read_to_string(dir.path().join("replay.err")).unwrap();
    assert!(stderr.lines().any(|line| line == "from sh"), "{stderr:?}");
    assert!(stderr.contains("block 2"), "{stderr:?}");
    assert!(!dir.path().join("unexpected").exists());
}

#[test]
fn notebook_play_applies_the_accepted_default_to_every_block() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("book.md"),
        r#"```sh
printf 'first=%s\n' '{{target:first}}'
```
```sh
printf 'second=%s/%s\n' '{{target:second}}' '{{target}}'
```
"#,
    )
    .unwrap();
    let command = format!("cd '{}'; notebook-play book.md", dir.path().display());
    let output =
        common::run_dsh_with_input(["-c", &command], Some(b"\n\n\n"), Duration::from_secs(5));
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.lines().any(|line| line == "first=first"), "{stdout}");
    assert!(
        stdout.lines().any(|line| line == "second=first/first"),
        "{stdout}"
    );
}

#[test]
fn notebook_play_requires_confirmation_before_each_block() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("book.md"),
        "```\ntouch skipped\n```\n```sh\ntouch unconfirmed\n```\n",
    )
    .unwrap();
    let command = format!("cd '{}'; notebook-play book.md", dir.path().display());
    let output =
        common::run_dsh_with_input(["-c", &command], Some(b"n\n "), Duration::from_secs(5));
    assert!(output.status.success(), "{output:?}");
    assert!(!dir.path().join("skipped").exists());
    assert!(!dir.path().join("unconfirmed").exists());
}

#[test]
fn notebook_startup_rejects_missing_parent_and_invalid_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let invalid = dir.path().join("invalid.md");
    std::fs::write(&invalid, [0xff]).unwrap();
    let marker = dir.path().join("executed");
    let command = format!("touch '{}'", marker.display());
    for path in [dir.path().join("missing/book.md"), invalid.clone()] {
        let path = path.to_str().unwrap();
        let output = common::run_dsh(["--notebook", path, "-c", &command], Duration::from_secs(5));
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(path),
            "{output:?}"
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("Active"));
        assert!(!marker.exists());
    }
    assert_eq!(std::fs::read(&invalid).unwrap(), [0xff]);
    let output = common::run_command(&format!("notebook-play '{}'", invalid.display()));
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains(invalid.to_str().unwrap()));
}

#[test]
fn notebook_append_failure_reports_path_and_preserves_command_status() {
    let dir = tempfile::tempdir().unwrap();
    let book = dir.path().join("new.md");
    let old = dir.path().join("recorded.md");
    let input = format!(
        "mv '{0}' '{1}'; mkdir '{0}'\necho still-running; exit 17\n",
        book.display(),
        old.display()
    );
    let output = common::run_dsh_with_input(
        ["--notebook", book.to_str().unwrap()],
        Some(input.as_bytes()),
        Duration::from_secs(5),
    );
    assert_eq!(output.status.code(), Some(17), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("append") && stderr.contains(book.to_str().unwrap()),
        "{stderr:?}"
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("still-running"));
    assert!(std::fs::read_to_string(old).unwrap().contains("mkdir"));
}

#[test]
fn read_exact_script_prefix_fixture() {
    use std::io::Read;
    use std::os::fd::AsFd;

    if std::env::var_os("DSH_TEST_READ_SCRIPT_PREFIX").is_none() {
        return;
    }
    let fd = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
    let mut prefix = [0; 11];
    std::fs::File::from(fd).read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"true\ntrue\nx");
}

#[test]
fn script_stdin_resumes_after_a_child_reads_lines_and_part_of_a_line() {
    let executable = std::env::current_exe().unwrap();
    let executable = shell_words::quote(executable.to_str().unwrap());
    let script = format!(
        "DSH_TEST_READ_SCRIPT_PREFIX=1 {executable} --exact read_exact_script_prefix_fixture > /dev/null\n\
         true\ntrue\nxprintf 'child:%s\\n' \"$?\"\nread value\nbuiltin input\nprintf '<%s>\\n' \"$value\"\n"
    );
    let timeout = Duration::from_secs(5);
    let pipe = common::run_dsh_with_input([] as [&str; 0], Some(script.as_bytes()), timeout);

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script");
    std::fs::write(&path, script).unwrap();
    let file = common::run_dsh(
        [
            "-c",
            "\"$0\" < \"$1\"",
            env!("CARGO_BIN_EXE_dogesh"),
            path.to_str().unwrap(),
        ],
        timeout,
    );
    for output in [pipe, file] {
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, b"child:0\n<builtin input>\n");
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn unsupported_heredoc_stops_regular_file_input() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("script");
    std::fs::write(&path, "cat <<'END'\necho BODY\nEND\necho AFTER\n").unwrap();
    let output = common::run_dsh(
        [
            "-c",
            "\"$0\" < \"$1\"",
            env!("CARGO_BIN_EXE_dogesh"),
            path.to_str().unwrap(),
        ],
        Duration::from_secs(5),
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported here-document"));
}
