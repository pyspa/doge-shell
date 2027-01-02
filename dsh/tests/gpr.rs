//! Exercise check modes with a local gh stand-in and no GitHub credentials.
mod common;

use std::{fs, os::unix::fs::PermissionsExt, process::Output};

fn run(args: &str, gh: &str) -> Output {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [("git", "exit 0"), ("gh", gh)] {
        let path = dir.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let command = format!("export PATH='{}'; gpr {args}", dir.path().display());
    common::run_dsh(["-c", &command], std::time::Duration::from_secs(30))
}

#[test]
fn failed_filter_preserves_failure_status_and_links() {
    let out = run(
        "--checks 42 --failed",
        r#"
[ "$1 $2 $3" = 'pr checks 42' ] || exit 4
echo '[{"bucket":"pass","name":"hidden"},{"bucket":"fail","name":"linux","link":"https://example.org/1"},{"bucket":"cancel","name":"mac"}]'
"#,
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("linux")
            && text.contains("https://example.org/1")
            && text.contains("mac")
            && !text.contains("hidden"),
        "{text}"
    );
}

#[test]
fn default_target_and_watch_shorthands() {
    let out = run(
        "--checks",
        r#"
[ "$1 $2 $3" = 'pr checks --json' ] || exit 4
echo '[{"bucket":"pending","name":"lint"}]'
"#,
    );
    assert_eq!(out.status.code(), Some(8), "{out:?}");
    let out = run(
        "--watch",
        r#"
case "$2" in
view) echo 71 ;;
checks) [ "$3" = 71 ] || exit 5
echo '[{"bucket":"pass","name":"test","startedAt":"2026-01-01T12:00:00Z","completedAt":"2026-01-01T12:00:42Z"}]' ;;
*) exit 6 ;;
esac"#,
    );
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("42s"));
    let out = run(
        "--failed",
        "echo '[{\"bucket\":\"pass\",\"name\":\"hidden\"}]'",
    );
    assert!(
        out.status.success() && !String::from_utf8_lossy(&out.stdout).contains("hidden"),
        "{out:?}"
    );
}

#[test]
fn invalid_modes_and_cli_errors_never_look_successful() {
    for args in [
        "--checks --create",
        "--watch --web",
        "--failed --draft",
        "--checks nope",
        "--checks 1 2",
        "--checks 0",
    ] {
        let out = run(args, "exit 0");
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("Usage: gpr"),
            "{args} {out:?}"
        );
    }
    for gh in [
        "echo '[]'",
        "echo invalid",
        "echo 'authentication failed' >&2; exit 1",
    ] {
        let out = run("--checks", gh);
        assert!(!out.status.success() && !out.stderr.is_empty(), "{out:?}");
    }
}

#[test]
fn watch_waits_for_pending_jobs_even_after_failure() {
    let out = run(
        "--watch --failed 12",
        r#"
[ "$1 $2 $3" = 'pr checks 12' ] || exit 4
if [ -e "$0.seen" ]; then
    echo '[{"name":"broken","bucket":"fail"},{"name":"second","bucket":"fail"}]'
else
    : > "$0.seen"
    echo '[{"name":"broken","bucket":"fail"},{"name":"waiting","bucket":"pending"}]'
fi"#,
    );
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("1 pending") && text.contains("second") && !text.contains("waiting"),
        "{text}"
    );
}

#[test]
fn web_shortcut_and_help_remain_available() {
    let out = run("-w", r#"[ "$*" = "pr list --web" ]"#);
    assert!(out.status.success(), "{out:?}");
    for out in [run("--help", "exit 1"), common::run_command("help gpr")] {
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("--watch"),
            "{out:?}"
        );
    }
}

#[test]
fn interrupting_gh_returns_130_during_lookup_or_poll() {
    for args in ["--watch", "--watch 42"] {
        let out = run(args, "kill -INT $$");
        assert_eq!(out.status.code(), Some(130), "{out:?}");
    }
}
