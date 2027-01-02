use super::{Capture, count, editor_git::start};
use std::{fs, io::Write};

const PROMPT: &[u8] = b"\x1b]133;B\x1b\\";

#[track_caller]
fn choose(shell: &mut Capture, input: &str, marker: &str, keys: &[u8]) {
    let before = shell.bytes.len();
    shell.master.write_all(input.as_bytes()).unwrap();
    shell.pump(|b| {
        let b = &b[before..];
        (count(b, b"pick>") > 0 || count(b, b"ef>") > 0) && count(b, marker.as_bytes()) > 0
    });
    let before = shell.bytes.len();
    shell.master.write_all(keys).unwrap();
    let closed = if input.ends_with('\r') {
        PROMPT
    } else {
        b"\x1b[?1049l"
    };
    shell.pump(|b| count(&b[before..], closed) > 0);
    shell.wait_for_editor();
}

fn submit(shell: &mut Capture, suffix: &str) {
    let before = shell.bytes.len();
    write!(shell.master, "{suffix}\r").unwrap();
    shell.pump(|b| count(&b[before..], PROMPT) > 0);
}

#[test]
fn pick_matches_full_rows_and_captures_only_the_requested_column() {
    let root = tempfile::tempdir().unwrap();
    fs::write(
        root.path().join("rows.json"),
        r#"[{"id":12,"name":"other"},{"id":42,"name":"needle"}]"#,
    )
    .unwrap();
    let mut shell = start(&root, &[]);
    choose(
        &mut shell,
        "cat rows.json |: from-json | sort id | pick ID --query needle |>\r",
        "42",
        b"\r",
    );
    submit(&mut shell, "out > single");
    assert_eq!(
        fs::read_to_string(root.path().join("single"))
            .unwrap()
            .trim(),
        "42"
    );
    choose(
        &mut shell,
        "cat rows.json |: from-json | pick id --multi |>\r",
        "other",
        b"\t\t\r",
    );
    submit(&mut shell, "out > multi");
    let result = fs::read_to_string(root.path().join("multi")).unwrap();
    let mut lines: Vec<_> = result.trim().lines().collect();
    lines.sort();
    assert_eq!(lines, ["12", "42"]);
}

#[test]
fn pick_shortcuts_quote_one_word_and_preserve_the_draft() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start(
        &root,
        &[
            ("fd", r#"printf '%s\000' "-file 'x; echo nope""#),
            ("git", r#"printf 'feat/one\tabc123\n'"#),
            ("docker", r#"printf 'server\timage\tUp\n'"#),
            ("pick-editor", r#"printf '%s\n' "$@" > opened"#),
        ],
    );
    choose(&mut shell, "echo 日本 \x14", "file", b"\r");
    choose(&mut shell, " \x18g", "abc123", b"\r");
    choose(&mut shell, " \x18d", "image", b"\r");
    choose(&mut shell, " \x18p", "pick>", b"\x1b");
    choose(&mut shell, "\x18f", "file", b"\r");
    shell.pump(|_| fs::read_to_string(root.path().join("opened")).is_ok_and(|s| s.ends_with('\n')));
    assert!(
        fs::read_to_string(root.path().join("opened"))
            .unwrap()
            .ends_with("/-file 'x; echo nope\n")
    );
    submit(&mut shell, "> result");
    assert_eq!(
        fs::read_to_string(root.path().join("result")).unwrap(),
        "日本 ./-file 'x; echo nope feat/one server\n"
    );
}

#[test]
fn pick_uses_docker_schema_for_capture_and_escape_keeps_prior_output() {
    let root = tempfile::tempdir().unwrap();
    let mut shell = start(
        &root,
        &[(
            "docker",
            r#"printf '%s\n' '{"ID":"abc123","Repository":"worker"}'"#,
        )],
    );
    choose(
        &mut shell,
        "docker images |: pick image_id |>\r",
        "worker",
        b"\r",
    );
    choose(
        &mut shell,
        "docker images |: pick repository |>\r",
        "worker",
        b"\x1b",
    );
    submit(&mut shell, "out > selected");
    assert_eq!(
        fs::read_to_string(root.path().join("selected"))
            .unwrap()
            .trim(),
        "abc123"
    );
}
