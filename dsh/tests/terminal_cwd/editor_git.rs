use super::{Capture, count, start_capture};
use std::{fs, io::Write, os::unix::fs::PermissionsExt};

const PROMPT: &[u8] = b"\x1b]133;B\x1b\\";

pub(super) fn start(root: &tempfile::TempDir, tools: &[(&str, &str)]) -> Capture {
    for (name, body) in tools {
        let path = root.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut shell = start_capture(root, &root.path().canonicalize().unwrap());
    shell.pump(|b| count(b, PROMPT) == 1);
    shell
        .master
        .write_all(b"export PATH=.:$PATH; export VISUAL=pick-editor\r")
        .unwrap();
    shell.pump(|b| count(b, PROMPT) == 2);
    shell
}

fn pick(shell: &mut Capture, command: &str, marker: &str, key: u8) {
    let before = shell.bytes.len();
    let prompt = if command.starts_with("ef") {
        "ef>"
    } else {
        "gco>"
    };
    write!(shell.master, "{command}\r").unwrap();
    shell.pump(|b| {
        count(&b[before..], prompt.as_bytes()) > 0 && count(&b[before..], marker.as_bytes()) > 0
    });
    shell.master.write_all(&[key]).unwrap();
    shell.pump(|b| count(&b[before..], PROMPT) > 0);
    shell.wait_for_editor();
    assert_eq!(
        count(&shell.bytes[before..], b"\x1b]133;D;0\x1b\\"),
        1,
        "{command}"
    );
}

#[test]
fn ef_search_changed_and_recent_open_literal_files() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    for path in ["needle 日本 file", "renamed.rs", "old.rs"] {
        fs::write(cwd.join(path), "").unwrap();
    }
    let mut shell = start(
        &root,
        &[
            ("fd", r#"printf '%s\000' other 'needle 日本 file'"#),
            ("pick-editor", r#"printf '%s\n' "$@" >> opened"#),
            (
                "git",
                r#"case "$1" in
            rev-parse) pwd ;;
            status) printf 'R  renamed.rs\000old.rs\000 D deleted\000' ;;
            *) exit 1 ;;
        esac"#,
            ),
        ],
    );
    pick(&mut shell, "ef needle", "file", 27);
    assert!(!cwd.join("opened").exists());
    pick(&mut shell, "ef needle", "file", 13);
    pick(&mut shell, "ef --changed", "renamed.rs", 13);
    pick(&mut shell, "ef --recent needle", "file", 13);
    assert_eq!(
        fs::read_to_string(cwd.join("opened")).unwrap(),
        format!(
            "{0}/needle 日本 file\n{0}/renamed.rs\n{0}/needle 日本 file\n",
            cwd.display()
        )
    );
}

#[test]
fn gco_filters_before_enter_and_never_checks_out_on_cancel_or_empty_results() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start(
        &root,
        &[(
            "git",
            r#"case "$1" in
        rev-parse) echo .git ;;
        for-each-ref) printf 'refs/heads/first\000\nrefs/heads/feature/needle\000\n' ;;
        checkout) printf '%s\n' "$@" >> checked ;;
        *) exit 1 ;;
    esac"#,
        )],
    );
    pick(&mut shell, "gco nothingmatches", "gco>", 13);
    pick(&mut shell, "gco feature", "needle", 27);
    let call = root.path().join("checked");
    assert!(!call.exists());
    pick(&mut shell, "gco feature", "needle", 13);
    assert_eq!(
        fs::read_to_string(call).unwrap(),
        "checkout\nfeature/needle\n"
    );
}

#[test]
fn ef_grep_opens_matching_line_and_cancel_is_inert() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().canonicalize().unwrap();
    fs::write(cwd.join("a b:1.rs"), "firstline\nneedle\nlastline\n").unwrap();
    let mut shell = start(
        &root,
        &[
            (
                "git",
                r#"case "$1" in rev-parse) pwd ;; status) printf ' M a b:1.rs\000' ;; esac"#,
            ),
            (
                "rg",
                r#"for last do :; done
printf '%s\n' "$last" >> searches
printf '%s\n' \
'{"type":"context","data":{"path":{"text":"a b:1.rs"},"lines":{"text":"firstline\n"},"line_number":1}}' \
'{"type":"match","data":{"path":{"text":"a b:1.rs"},"lines":{"text":"needle\n"},"line_number":2}}' \
'{"type":"context","data":{"path":{"text":"a b:1.rs"},"lines":{"text":"lastline\n"},"line_number":3}}'"#,
            ),
            ("emacsclient", r#"printf '%s\n' "$@" > opened"#),
        ],
    );
    pick(&mut shell, "ef --grep needle", "firstline", 27);
    assert!(!cwd.join("opened").exists());
    shell
        .master
        .write_all(b"export DISPLAY=localhost:10.0\r")
        .unwrap();
    shell.pump(|b| count(b, PROMPT) == 4);
    pick(
        &mut shell,
        "ef --grep needle --changed --emacs",
        "lastline",
        13,
    );
    assert_eq!(
        fs::read_to_string(cwd.join("searches")).unwrap(),
        format!(".\n{}/a b:1.rs\n", cwd.display())
    );
    let args = fs::read_to_string(cwd.join("opened")).unwrap();
    assert!(
        args.ends_with(&format!("+2\n{}/a b:1.rs\n", cwd.display())),
        "{args}"
    );
}

#[test]
fn remote_operations_require_confirmation_and_keep_slashes_literal() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start(
        &root,
        &[(
            "git",
            r#"case "$1" in
    symbolic-ref) echo refs/heads/local ;;
    remote) echo origin ;;
    for-each-ref) printf 'refs/remotes/origin/HEAD\000refs/remotes/origin/main\nrefs/remotes/origin/feature/a;b\000\n' ;;
    push|pull) printf '%s\n' "$@" >> calls ;;
    *) exit 1 ;;
esac"#,
        )],
    );
    let path = root.path().join("calls");
    for (cmd, answer) in [
        ("gpush", "n"),
        ("gpush feature >push.log", "y"),
        ("gpull --ff-only >pull.log", "y"),
    ] {
        let before = shell.bytes.len();
        write!(shell.master, "{cmd}\r").unwrap();
        shell.pump(|b| count(&b[before..], b"a;b") > 0);
        shell.master.write_all(b"\r").unwrap();
        shell.pump(|b| count(&b[before..], b"[y/N]") > 0);
        write!(shell.master, "{answer}\r").unwrap();
        shell.pump(|b| count(&b[before..], PROMPT) > 0);
        shell.wait_for_editor();
        if answer == "n" {
            assert!(!path.exists());
        }
    }
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "push\n--no-follow-tags\n--\norigin\nHEAD:refs/heads/feature/a;b\npull\n--ff-only\n--no-rebase\n--\norigin\nrefs/heads/feature/a;b\n"
    );
}
