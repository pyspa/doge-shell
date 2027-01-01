//! Exercise the builtin without requiring an installed copy of rrc.
mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;

fn fake_rrc(script: &str) -> tempfile::TempDir {
    let bin = tempfile::tempdir().unwrap();
    let rrc = bin.path().join("rrc");
    fs::write(&rrc, script).unwrap();
    fs::set_permissions(rrc, fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn list_uses_shell_path_and_environment_and_preserves_whitespace() {
    let bin = fake_rrc(
        r#"#!/bin/sh
[ "$#" = 1 ] && [ "$1" = list ] || exit 2
printf '%s\n' "$RRC_ROOT/日本 one" "$RRC_ROOT/two "
"#,
    );
    let output = common::run_command(&format!(
        "export PATH='{}'; export RRC_ROOT='/repo root'; gcd --list",
        bin.path().display()
    ));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        "/repo root/日本 one\n/repo root/two \n".as_bytes()
    );
}

#[test]
fn help_and_noninteractive_guard_work_without_rrc() {
    for (args, success, message) in [
        ("gcd --help", true, "Usage: gcd"),
        ("ed --help", true, "Usage: ed"),
        ("help ed", true, "emacsclient"),
        ("ed doge", false, "interactive"),
        ("help gcd", true, "gcd --list"),
        ("gcd doge", false, "interactive"),
        ("gcd --list", false, "command not found: rrc"),
    ] {
        let output = common::run_command(&format!("unset PATH; {args}"));
        assert_eq!(output.status.success(), success, "{output:?}");
        let stream = if success {
            output.stdout
        } else {
            output.stderr
        };
        assert!(
            String::from_utf8_lossy(&stream).contains(message),
            "{stream:?}"
        );
    }
}

#[test]
fn list_never_prints_partial_results_after_failure_or_invalid_paths() {
    for (body, expected) in [
        ("echo 'bad config' >&2; exit 7", "bad config"),
        ("printf 'bad\\377\\n'", "non-UTF-8"),
        ("printf 'bad\\033\\n'", "control character"),
    ] {
        let bin = fake_rrc(&format!("#!/bin/sh\necho /partial\n{body}\n"));
        let output = common::run_command(&format!(
            "export PATH='{}'; gcd --list",
            bin.path().display()
        ));
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(expected),
            "{output:?}"
        );
    }
}
