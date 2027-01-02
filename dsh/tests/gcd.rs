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
        ("cdf --help", true, "Usage: cdf"),
        ("help cdf", true, "fd"),
        ("cdf test", false, "interactive"),
        ("gstatus --help", true, "Usage: gstatus"),
        ("help gstatus", true, "rrc"),
        ("gstatus", false, "command not found: rrc"),
        ("gcd --help", true, "Usage: gcd"),
        ("ed --help", true, "Usage: ed"),
        ("help ed", true, "emacsclient"),
        ("ed doge", false, "interactive"),
        ("help gcd", true, "gcd --list"),
        ("gcd doge", false, "interactive"),
        ("gpush --help", true, "Usage: gpush"),
        ("help gpull", true, "--ff-only"),
        ("gpush feature", false, "interactive"),
        ("gpull --ff-only", false, "interactive"),
        ("gpush --force", false, "Usage: gpush"),
        ("gcd --ahead --behind", false, "Usage: gcd"),
        ("gcd --dirty", false, "interactive"),
        ("gcd --dirty --list", false, "command not found: rrc"),
        ("gtoday --help", true, "Usage: gtoday"),
        ("help gtoday", true, "user.email"),
        ("gtoday --bad", false, "Usage: gtoday"),
        ("gtoday --all", false, "command not found: rrc"),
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

#[test]
fn gstatus_empty_list_is_valid_json() {
    let bin = fake_rrc("#!/bin/sh\nexit 0\n");
    let output = common::run_command(&format!(
        "export PATH='{}'; gstatus --json",
        bin.path().display()
    ));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"[]\n");
}

#[test]
fn gstatus_reports_local_changes_and_divergence_even_with_a_stale_entry() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("日本 repo");
    fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .env_clear()
            .env("HOME", dir.path())
            .current_dir(&repo)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    fs::write(repo.join("file"), "initial").unwrap();
    git(&["add", "file"]);
    git(&["commit", "-qm", "base"]);
    git(&["branch", "remote"]);
    git(&["branch", "--set-upstream-to=remote"]);
    git(&["commit", "--allow-empty", "-qm", "local"]);
    git(&["checkout", "-q", "remote"]);
    git(&["commit", "--allow-empty", "-qm", "other"]);
    git(&["checkout", "-q", "main"]);
    fs::write(repo.join("file"), "staged").unwrap();
    git(&["add", "file"]);
    fs::write(repo.join("file"), "unstaged").unwrap();
    fs::write(repo.join("new\nfile"), "untracked").unwrap();
    let bin = fake_rrc("#!/bin/sh\nprintf '%s\\n' \"$REPO/stale\" \"$REPO\"\n");
    let run = |args: &str| {
        common::run_command(&format!(
            "export PATH='{}':$PATH; export REPO='{}'; export GIT_DIR=bad; gstatus {args}",
            bin.path().display(),
            repo.display()
        ))
    };
    let output = run("--json");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        rows[0],
        serde_json::json!({
            "branch": "main", "upstream": "remote", "ahead": 1, "behind": 1,
            "staged": 1, "unstaged": 1, "untracked": 1, "conflicts": 0, "path": repo
        })
    );
    assert!(rows[1]["error"].is_string());
    let table = String::from_utf8(run("").stdout).unwrap();
    assert!(
        table.contains("staged=1 unstaged=1 untracked=1") && table.contains("error:"),
        "{table}"
    );
}

#[test]
fn dirty_list_and_daily_counts_use_the_listed_roots() {
    let root = tempfile::tempdir().unwrap();
    let bin = fake_rrc(
        r#"#!/bin/sh
printf '%s\n' "$ROOT/one space" "$ROOT/two" "$ROOT/two"
"#,
    );
    for name in ["one space", "two"] {
        let repo = root.path().join(name);
        fs::create_dir(&repo).unwrap();
        let git = |args: &[&str]| {
            let result = std::process::Command::new("git")
                .current_dir(&repo)
                .env_clear()
                .env("HOME", root.path())
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        git(&["init", "-q"]);
        git(&["config", "user.name", "mopemope"]);
        git(&["config", "user.email", "me@example.org"]);
        fs::write(repo.join("file\nname"), "a\nb\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        git(&[
            "commit",
            "--allow-empty",
            "--author=mopemope <other@example.org>",
            "-qm",
            "other",
        ]);
        if name == "one space" {
            fs::write(repo.join("file\nname"), "a\n").unwrap();
            git(&["commit", "-qam", "second"]);
            fs::write(repo.join("new"), "untracked").unwrap();
            git(&["config", "log.showRoot", "false"]);
        } else {
            // A backdated tip must not hide its parent from today's report.
            let status = std::process::Command::new("git")
                .current_dir(&repo)
                .env_clear()
                .env("HOME", root.path())
                .env("GIT_COMMITTER_DATE", "2000-01-01T01:00:00Z")
                .args(["commit", "--allow-empty", "-qm", "backdated"])
                .status()
                .unwrap();
            assert!(status.success());
        }
    }
    let run = |args: &str| {
        let out = common::run_command(&format!(
            "export PATH='{}':$PATH; export ROOT='{}'; {args}",
            bin.path().display(),
            root.path().display()
        ));
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let path = root.path().join("one space");
    assert_eq!(run("gcd --dirty --list"), format!("{}\n", path.display()));
    let data: serde_json::Value = serde_json::from_str(&run("gtoday --all --json")).unwrap();
    assert_eq!(data["repositories"].as_array().unwrap().len(), 2);
    assert_eq!(
        data["total"],
        serde_json::json!({"commits":3,"added":4,"deleted":1})
    );
    let single = run(&format!("cd '{}'; gtoday", path.display()));
    assert!(single.contains("+2") && single.contains("-1"), "{single}");
}

#[test]
fn daily_summary_keeps_unborn_checkout_and_reports_unavailable_entries() {
    let root = tempfile::tempdir().unwrap();
    let bin = fake_rrc(
        r#"#!/bin/sh
printf '%s\n' "$ROOT" "$ROOT/stale"
"#,
    );
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "me@example.org"],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(root.path())
                .env_clear()
                .env("HOME", root.path())
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let result = common::run_command(&format!(
        "export PATH='{}':$PATH; export ROOT='{}'; export GIT_DIR=wrong; gtoday --json --all",
        bin.path().display(),
        root.path().display()
    ));
    assert_eq!(result.status.code(), Some(1));
    let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["repositories"][0]["commits"], 0);
    assert!(data["repositories"][1]["error"].is_string());
    assert_eq!(data["total"]["commits"], 0);
}

#[test]
fn gtoday_disables_lazy_fetch_in_the_current_checkout() {
    let bin = fake_rrc(
        r#"#!/bin/sh
[ "$GIT_NO_LAZY_FETCH" = 1 ] || exit 42
case "$1" in
    config) echo me@example.org ;;
    log) echo @me@example.org ;;
    *) exit 1 ;;
esac"#,
    );
    fs::rename(bin.path().join("rrc"), bin.path().join("git")).unwrap();
    let result = common::run_command(&format!(
        "export PATH='{}'; export GIT_NO_LAZY_FETCH=0; gtoday --json",
        bin.path().display()
    ));
    assert!(result.status.success(), "{result:?}");
    let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(data["total"]["commits"], 1);
}

#[test]
fn tracking_filters_include_divergence_and_skip_missing_upstreams() {
    let bin = fake_rrc("#!/bin/sh\nprintf '%s\\n' ahead behind both none equal both\n");
    for dir in ["ahead", "behind", "both", "none", "equal"] {
        fs::create_dir_all(bin.path().join(dir).join(".git")).unwrap();
    }
    let git = bin.path().join("git");
    fs::write(
        &git,
        r#"#!/bin/sh
echo '# branch.head main'
case "$3" in
ahead) echo '# branch.ab +2 -0' ;;
behind) echo '# branch.ab +0 -3' ;;
both) echo '# branch.ab +1 -1' ;;
equal) echo '# branch.ab +0 -0' ;;
none) echo '? new' ;;
*) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    for (args, paths) in [
        ("--ahead --list", "ahead\nboth\n"),
        ("--list --behind", "behind\nboth\n"),
        ("--diverged --list", "both\n"),
    ] {
        let out = common::run_command(&format!(
            "cd '{}'; export PATH=.; gcd {args}",
            bin.path().display()
        ));
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, paths.as_bytes());
    }
}
