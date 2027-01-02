mod common;

use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

fn tool(dir: &std::path::Path, name: &str, script: &str) {
    let file = dir.join(name);
    fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn ef_direct_and_new_pass_one_literal_path_to_the_selected_editor() {
    let dir = tempfile::tempdir().unwrap();
    tool(dir.path(), "editor", r#"printf '<%s>\n' "$@" > call"#);
    let file = "-日本 file #1";
    fs::write(dir.path().join(file), "original").unwrap();
    for (args, mode, name) in [
        ("-- '-日本 file #1'", "visual mode", file),
        ("--terminal --new 'new file'", "terminal", "new file"),
    ] {
        let output = common::run_command(&format!(
            "cd '{}'; export PATH='{}'; export VISUAL='editor \"visual mode\"'; export EDITOR='editor terminal'; ef {args}",
            dir.path().display(),
            dir.path().display()
        ));
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            fs::read_to_string(dir.path().join("call")).unwrap(),
            format!(
                "<{mode}>\n<{}>\n",
                dir.path().canonicalize().unwrap().join(name).display()
            )
        );
    }
    assert!(!dir.path().join("new file").exists());
}

#[test]
fn picker_help_and_invalid_requests() {
    for cmd in ["ef", "up", "gco", "glog"] {
        for request in [format!("help {cmd}"), format!("{cmd} --help")] {
            let output = common::run_command(&request);
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains(&format!("Usage: {cmd}")),
                "{output:?}"
            );
        }
    }
    for args in [
        "ef",
        "ef --changed",
        "ef --recent",
        "ef --new",
        "ef --grep",
        "ef --grep x --new",
        "up 0",
        "up --bad",
        "ef --changed --new a",
        "ef --bad",
        "gco a b",
    ] {
        let output = common::run_command(args);
        assert!(
            !output.status.success() && !output.stderr.is_empty(),
            "{args} {output:?}"
        );
    }
}

#[test]
fn git_selection_preserves_checkout_and_adds_read_only_show() {
    let dir = tempfile::tempdir().unwrap();
    tool(
        dir.path(),
        "git",
        r#"case "$1" in
    rev-parse) echo .git ;;
    for-each-ref) printf 'refs/heads/main\000\n' ;;
    log) printf '%s\n' '*   abcdef1 merge' '|\' '| * 1234567 second' '|/' ;;
    checkout|show) printf '%s\n' "$@" >> call; echo diff ;;
    *) exit 1 ;;
esac"#,
    );
    for (cmd, input, expected) in [
        ("gco missing", "", ""),
        ("gco", "", "checkout\nmain\n"),
        ("glog --show --oneline", "1\n", "show\nabcdef1\n--\n"),
        ("glog --show -n 2", "2\n", "show\n1234567\n--\n"),
        ("glog --show", "q\n", ""),
        ("glog", "1\nn\n", ""),
        ("glog", "1\ny\n", "checkout\nabcdef1\n"),
    ] {
        fs::write(dir.path().join("call"), "").unwrap();
        let command = format!(
            "cd '{}'; export PATH='{}'; {cmd}",
            dir.path().display(),
            dir.path().display()
        );
        let result = common::run_dsh_with_input(
            ["-c", &command],
            Some(input.as_bytes()),
            Duration::from_secs(5),
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("call")).unwrap(),
            expected,
            "{cmd} {result:?}"
        );
        if cmd == "gco missing" {
            assert!(!result.status.success());
        } else {
            assert!(result.status.success(), "{cmd} {result:?}");
        }
        if cmd.contains("--show") {
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(!stdout.contains("detached HEAD"));
            assert_eq!(stdout, if expected.is_empty() { "" } else { "diff\n" });
        }
    }
}

#[test]
fn glog_show_propagates_git_failure_without_checkout() {
    let dir = tempfile::tempdir().unwrap();
    tool(
        dir.path(),
        "git",
        r#"case "$1" in
        rev-parse) echo .git ;;
        log) echo '* abcdef1 example' ;;
        show) echo failed >&2; exit 17 ;;
        *) exit 2 ;;
    esac"#,
    );
    let command = format!("export PATH='{}'; glog --show", dir.path().display());
    let result = common::run_dsh_with_input(["-c", &command], Some(b"1\n"), Duration::from_secs(5));
    assert_eq!(result.status.code(), Some(17), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("failed"));
}

#[test]
fn ef_emacs_passes_a_file_to_the_frame_launcher() {
    let dir = tempfile::tempdir().unwrap();
    tool(dir.path(), "emacsclient", r#"printf '%s\n' "$@" > call"#);
    let output = common::run_command(&format!(
        "cd '{}'; export PATH='{}'; export DISPLAY=localhost:10.0; ef --emacs --new 'memo file'",
        dir.path().display(),
        dir.path().display()
    ));
    assert!(output.status.success(), "{output:?}");
    let args = fs::read_to_string(dir.path().join("call")).unwrap();
    assert!(args.starts_with("--create-frame\n--no-wait\n"));
    assert!(args.ends_with(&format!(
        "--\n{}/memo file\n",
        dir.path().canonicalize().unwrap().display()
    )));
}

#[test]
fn up_moves_to_ancestors_and_updates_oldpwd() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let dir = root.join("src/a/src/b/c");
    fs::create_dir_all(&dir).unwrap();
    for (arg, expected) in [
        ("", "src/a/src/b"),
        ("3", "src/a"),
        ("src", "src/a/src"),
        ("--root", ""),
    ] {
        tool(&dir, "git", &format!("echo '{}'", root.display()));
        let output = common::run_command(&format!(
            "cd '{}'; export PATH=.:$PATH; up {arg}; pwd; cd -; pwd",
            dir.display()
        ));
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            text.lines()
                .any(|s| s == root.join(expected).to_string_lossy().trim_end_matches('/')),
            "{arg}: {output:?}"
        );
        assert!(
            text.trim_end().ends_with(dir.to_str().unwrap()),
            "{output:?}"
        );
    }
}
