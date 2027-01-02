//! CLI regressions exercised in a private HOME and XDG tree.
mod common;

use common::process::{DEFAULT_CASE_TIMEOUT, contract_env, wait_child_with_output_deadline};
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

fn run(dir: &TempDir, args: &[&str]) -> Output {
    run_with_env(dir, args, &[])
}

fn run_with_env(dir: &TempDir, args: &[&str], extra: &[(&OsStr, &OsStr)]) -> Output {
    let _guard = common::serial_guard();
    let child = Command::new(env!("CARGO_BIN_EXE_dogesh"))
        .args(args)
        .env_clear()
        .envs(contract_env(dir))
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .envs(extra.iter().copied())
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let pgid = nix::unistd::Pid::from_raw(child.id() as i32);
    wait_child_with_output_deadline(child, pgid, DEFAULT_CASE_TIMEOUT).unwrap()
}

fn command(dir: &TempDir, script: &str) -> Output {
    run(dir, &["-c", script])
}

fn report(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn history_path(dir: &TempDir) -> PathBuf {
    dir.path().join("data/dogesh/dsh_cmd_history.db")
}

#[test]
fn startup_skips_non_utf8_environment_entries_without_changing_valid_ones() {
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let output = run_with_env(
        &dir,
        &["-c", r#"echo "$DSH_VALID" "${DSH_BAD:-absent}"; env"#],
        &[
            (OsStr::new("DSH_VALID"), OsStr::new("日本語�")),
            (OsStr::new("DSH_BAD"), OsStr::from_bytes(b"broken\xff")),
            (OsStr::from_bytes(b"DSH_KEY\xff"), OsStr::new("bad-name")),
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().next(), Some("日本語� absent"));
    assert!(stdout.lines().any(|line| line == "DSH_VALID=日本語�"));
    assert!(!stdout.contains("DSH_BAD="));
    assert!(!stdout.contains("DSH_KEY"));
}

#[test]
fn saved_commands_report_database_errors_instead_of_missing_entries() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data/dogesh");
    for file in ["dsh.db", "dsh_snippets.db"] {
        std::fs::create_dir_all(data.join(file)).unwrap();
    }
    for script in [
        "snippet list",
        "snippet example",
        "snippet run example",
        "snippet remove example",
        "bookmark list",
        "bookmark example",
        "bookmark run example",
        "bookmark remove example",
        "z aliases",
        "z example",
        "z rm example",
    ] {
        let output = command(&dir, script);
        assert!(!output.status.success(), "{script}: {output:?}");
        assert!(output.stdout.is_empty(), "{script}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("database"),
            "{script}: {output:?}"
        );
    }
}

#[test]
fn saved_commands_do_not_skip_unreadable_rows() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data/dogesh");
    std::fs::create_dir_all(&data).unwrap();
    for (file, sql) in [
        (
            "dsh.db",
            "INSERT INTO bookmarks (name, command, created_at) VALUES ('bad', X'FF', 0);
            INSERT INTO dir_aliases (name, path) VALUES ('bad', X'FF');",
        ),
        (
            "dsh_snippets.db",
            "INSERT INTO snippets (name, command, created_at) VALUES ('bad', X'FF', 0);",
        ),
    ] {
        let db = doge_shell::db::Db::new(data.join(file)).unwrap();
        db.get_connection().execute_batch(sql).unwrap();
    }
    for script in [
        "snippet list",
        "snippet bad",
        "bookmark list",
        "bookmark bad",
        "z aliases",
        "z bad",
    ] {
        let output = command(&dir, script);
        assert!(!output.status.success(), "{script}: {output:?}");
        assert!(output.stdout.is_empty(), "{script}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("database"),
            "{script}: {output:?}"
        );
    }
}

#[test]
fn empty_saved_command_stores_still_list_successfully() {
    let dir = tempfile::tempdir().unwrap();
    for (script, message) in [
        ("snippet list", "No snippets defined"),
        ("bookmark list", "No bookmarks defined"),
        ("z aliases", "No directory aliases defined"),
    ] {
        let output = command(&dir, script);
        assert!(output.status.success(), "{script}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains(message));
        assert!(output.stderr.is_empty(), "{script}: {output:?}");
    }
}

#[test]
fn command_mode_queries_saved_history_without_recording_the_query() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fish_history");
    std::fs::write(
        &source,
        "- cmd: echo test-history-entry\n  when: 1720000000\n",
    )
    .unwrap();
    let imported = run(
        &dir,
        &["import", "fish", "--path", source.to_str().unwrap()],
    );
    assert!(imported.status.success(), "{imported:?}");

    let entries = report(&command(&dir, "history --json"));
    assert_eq!(entries.as_array().unwrap().len(), 1, "{entries}");
    assert_eq!(entries[0]["entry"], "echo test-history-entry");
    assert_eq!(
        report(&run(&dir, &["--private", "-c", "history --json"])),
        serde_json::json!([])
    );
    assert_eq!(
        report(&command(&dir, "history --scope session --json")),
        serde_json::json!([])
    );
    assert_eq!(report(&command(&dir, "history --json")), entries);
}

#[test]
fn fish_import_finds_xdg_history_and_only_counts_new_occurrences() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("data/fish/fish_history");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    let first = "- cmd: echo repeat\n  when: 42\n- cmd: echo undated\n";
    std::fs::write(&source, first).unwrap();

    let imported = |args: &[&str], count: usize| {
        let output = run(&dir, args);
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("imported {count} command")),
            "{output:?}"
        );
    };
    imported(&["import", "fish"], 2);
    let before = report(&command(&dir, "history --json"));
    let backup = dir.path().join("backup");
    std::fs::copy(&source, &backup).unwrap();
    imported(&["import", "fish", "--path", backup.to_str().unwrap()], 0);
    assert_eq!(report(&command(&dir, "history --json")), before);

    // Reordered snapshot, two identical records in one second, and a late older record.
    std::fs::write(
        &source,
        format!("- cmd: echo repeat\n  when: 42\n- cmd: echo repeat\n  when: 5\n{first}"),
    )
    .unwrap();
    imported(&["import", "fish"], 2);
    imported(&["import", "fish"], 0);
    let entries = report(&command(&dir, "history repeat --json"));
    assert_eq!(entries[0]["count"], 3);
}

#[test]
fn fish_import_distinguishes_significant_bytes_across_files() {
    let dir = tempfile::tempdir().unwrap();
    for (name, source, count) in [
        (
            "left",
            b"- cmd: echo exact  \n  when: 42\n- cmd: echo \x80\n  when: 42\n".as_slice(),
            2,
        ),
        (
            "right",
            b"- cmd: echo exact\n  when: 42\n- cmd: echo \x81\n  when: 42\n".as_slice(),
            2,
        ),
        ("again", b"- cmd: echo \x81\n  when: 42\n".as_slice(), 0),
        (
            "carriage-return",
            b"- cmd: echo exact\r\n  when: 42\n".as_slice(),
            1,
        ),
        (
            "crlf-copy",
            b"- cmd: echo exact\r\n  when: 42\r\n- cmd: \r\n  when: 42\r\n".as_slice(),
            0,
        ),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, source).unwrap();
        let output = run(&dir, &["import", "fish", "--path", path.to_str().unwrap()]);
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("imported {count} command")),
            "{output:?}"
        );
    }
    let rows = report(&command(&dir, "history --json"));
    let rows = rows.as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["entry"] == "echo exact\r" && r["count"] == 1)
    );
    assert!(
        rows.iter()
            .any(|r| r["entry"] == "echo exact  " && r["count"] == 1)
    );
    assert!(
        rows.iter()
            .any(|r| r["entry"] == "echo exact" && r["count"] == 1)
    );
    assert!(
        rows.iter()
            .any(|r| r["entry"] == "echo �" && r["count"] == 2)
    );
}

#[test]
fn history_help_works_without_opening_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let output = command(&dir, "history --help");
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Usage: history"),
        "{output:?}"
    );
    assert!(!history_path(&dir).exists());
    assert_eq!(
        report(&command(&dir, "history --json")),
        serde_json::json!([])
    );
    assert!(!history_path(&dir).exists());
}

#[test]
fn command_mode_reports_unreadable_history_as_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "invalid sqlite data").unwrap();
    let output = command(&dir, "history --json");
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("history:"),
        "{output:?}"
    );
}

#[test]
fn saved_history_reads_a_legacy_database_without_changing_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE command_history (id INTEGER PRIMARY KEY, command TEXT, timestamp INTEGER);
         INSERT INTO command_history(command, timestamp) VALUES
            ('echo legacy-entry', 1720000000), ('echo newer', 1720000001), ('! old chat', 1720000002);",
    )
    .unwrap();
    drop(db);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
    let before = std::fs::read(&path).unwrap();

    let entries = report(&command(&dir, "history legacy --limit 1 --json"));
    assert_eq!(entries.as_array().unwrap().len(), 1, "{entries}");
    assert_eq!(entries[0]["entry"], "echo legacy-entry");
    assert_eq!(entries[0]["count"], 1);
    assert_eq!(entries[0]["cwd"], serde_json::Value::Null);
    let all = report(&command(&dir, "history --json"));
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["entry"], "echo newer");
    assert_eq!(
        report(&command(&dir, "history --author all --json")),
        serde_json::json!([])
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o400);
}

#[test]
fn saved_history_reports_a_row_decoding_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE command_history (
             id INTEGER PRIMARY KEY, command TEXT, timestamp INTEGER, exit_code INTEGER
         );
         INSERT INTO command_history(command, timestamp, exit_code)
             VALUES ('echo invalid-date', 'invalid', 0), ('echo invalid-status', 1, 'invalid');",
    )
    .unwrap();
    drop(db);

    let output = command(&dir, "history --json");
    assert_failed_history_read(&output);
    let db = rusqlite::Connection::open(history_path(&dir)).unwrap();
    db.execute(
        "DELETE FROM command_history WHERE command = 'echo invalid-date'",
        [],
    )
    .unwrap();
    drop(db);
    assert_failed_history_read(&command(&dir, "history --status failure --json"));
}

fn assert_failed_history_read(output: &Output) {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot read saved history"),
        "{output:?}"
    );
}

#[test]
fn persistent_blocks_read_saved_events_without_recording_the_query() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    let list = "blocks list --scope persistent --json";
    assert_eq!(report(&command(&dir, list)), serde_json::json!([]));
    assert!(!path.exists());

    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = doge_shell::db::Db::new(path).unwrap();
    let connection = db.get_connection();
    connection
        .execute_batch(
            "INSERT INTO command_events (command, started_at, author, is_command, exit_code) VALUES
             ('failed', 1, 'human', 1, 7), ('newer', 2, 'fixture', 1, 0);",
        )
        .unwrap();
    assert_eq!(
        report(&run(&dir, &["--private", "-c", list])),
        serde_json::json!([])
    );
    let events = report(&command(&dir, list));
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert_eq!(events[0]["command"], "newer");
    let failed = report(&command(&dir, &format!("{list} --failed --limit 1")));
    assert_eq!(failed.as_array().unwrap().len(), 1);
    assert_eq!(failed[0]["command"], "failed");
    assert_eq!(report(&command(&dir, list)), events);
}

#[test]
fn history_exit_filters_latest_rows_and_explicit_ledger_events_before_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = doge_shell::db::Db::new(path).unwrap();
    db.get_connection().execute_batch(
        "INSERT INTO command_history (command, timestamp, count, exit_code, is_command) VALUES
            ('cargo build', 1, 1, 101, 1), ('cargo test', 5, 4, 0, 1), ('cargo unknown', 6, 1, NULL, 1);
         INSERT INTO command_events (command, started_at, author, exit_code, is_command) VALUES
            ('cargo test', 2, 'human', 101, 1), ('cargo test', 3, 'human', 0, 1),
            ('cargo test', 4, 'human', 101, 1), ('cargo test', 5, 'human', 0, 1),
            ('cargo unknown', 6, 'human', NULL, 1);",
    ).unwrap();
    let rows = report(&command(&dir, "history --exit 101 --limit 1 --json cargo"));
    assert_eq!(rows[0]["entry"], "cargo build");
    assert_eq!(rows[0]["when"], 1);
    let successes = report(&command(&dir, "history --exit 0 --json"));
    assert_eq!(successes.as_array().unwrap().len(), 1);
    assert_eq!(successes[0]["count"], 4);
    let events = report(&command(&dir, "history --author all --exit 101 --json"));
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert_eq!(events[0]["command"], "cargo test");
    assert_eq!(events[0]["started_at"], 4);
    assert_eq!(events[1]["started_at"], 2);
    let latest = report(&command(
        &dir,
        "history --author human --exit 101 --limit 1 --json",
    ));
    assert_eq!(latest, serde_json::json!([events[0]]));
}

#[test]
fn saved_history_reads_committed_wal_entries_and_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let path = history_path(&dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = doge_shell::db::Db::new(path).unwrap();
    let connection = db.get_connection();
    connection.execute_batch(
        "INSERT INTO command_history (command, timestamp, is_command) VALUES ('echo aggregate', 1, 1);
         INSERT INTO command_events (command, started_at, author, is_command) VALUES
             ('echo event', 1, 'fixture', 1), ('echo unrelated', 2, 'other', 1);",
    ).unwrap();
    let entries = report(&command(&dir, "history --json"));
    assert_eq!(entries[0]["entry"], "echo aggregate");
    let events = report(&command(&dir, "history --author fixture --json"));
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["command"], "echo event");
}

#[test]
fn doctor_config_reports_startup_result_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config/dogesh/config.lisp");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let missing = report(&command(&dir, "doctor config --json"));
    assert_eq!(missing["details"]["config"]["load_status"], "missing");

    std::fs::write(&path, "(pref-status-line t)\n(unknown-fixture-function)\n").unwrap();
    let failed = report(&command(&dir, "doctor config --json"));
    assert_eq!(
        failed["details"]["config"]["load_status"],
        "evaluation_failed"
    );
    assert_eq!(failed["details"]["effective"]["status_line"], false);
    let text = command(&dir, "doctor config");
    assert!(text.status.success(), "{text:?}");
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("warn config evaluation-failed"),
        "{text:?}"
    );
    assert!(
        !String::from_utf8_lossy(&text.stdout).contains("ok config "),
        "{text:?}"
    );

    std::fs::write(&path, "(pref-status-line t)\n").unwrap();
    let loaded = report(&command(&dir, "doctor config --json"));
    assert_eq!(loaded["details"]["config"]["load_status"], "loaded");
    assert_eq!(loaded["details"]["effective"]["status_line"], true);

    std::fs::write(&path, [0xff]).unwrap();
    let unreadable = report(&command(&dir, "doctor config --json"));
    assert_eq!(
        unreadable["details"]["config"]["load_status"],
        "read_failed"
    );
}

#[test]
fn doctor_config_tracks_reload_and_reports_the_effective_values_after_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config/dogesh/config.lisp");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "(pref-status-line t)\n").unwrap();
    std::fs::write(
        dir.path().join("broken.lisp"),
        "(pref-status-line f) (unknown-fixture-function)\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("working.lisp"), "(pref-status-line f)\n").unwrap();

    let failed_reload = report(&command(
        &dir,
        "cp broken.lisp config/dogesh/config.lisp && reload; doctor config --json",
    ));
    assert_eq!(
        failed_reload["details"]["config"]["load_status"],
        "evaluation_failed"
    );
    assert_eq!(failed_reload["details"]["effective"]["status_line"], true);

    let recovered = report(&command(
        &dir,
        "cp working.lisp config/dogesh/config.lisp && reload > /dev/null && doctor config --json",
    ));
    assert_eq!(recovered["details"]["config"]["load_status"], "loaded");
    assert_eq!(recovered["details"]["effective"]["status_line"], false);
}

#[test]
fn history_validates_filters_and_searches_the_entire_phrase() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("fish_history");
    std::fs::write(
        &source,
        "- cmd: echo alpha one\n  when: 1\n- cmd: echo alpha two --status\n  when: 2\n",
    )
    .unwrap();
    assert!(
        run(
            &dir,
            &["import", "fish", "--path", source.to_str().unwrap()]
        )
        .status
        .success()
    );
    for (args, diagnostic) in [
        ("--scope cwdd", "cwdd"),
        ("--status failuer", "failuer"),
        ("--slow xx", "xx"),
        ("--since 2", "2"),
        ("--since 0h", "0h"),
        ("--since 18446744073709551615d", "18446744073709551615d"),
        ("--exit 256", "256"),
        ("--exit -1", "-1"),
        ("--limit xx", "xx"),
        ("--author", "--author"),
        ("--scope --json", "--scope"),
        ("--typo", "--typo"),
        ("alpha --query beta", "--query"),
    ] {
        let output = command(&dir, &format!("history --json {args}"));
        assert!(!output.status.success(), "{args}");
        assert!(output.stdout.is_empty(), "{args}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(diagnostic),
            "{args}"
        );
    }
    for (args, expected) in [
        ("alpha one", "echo alpha one"),
        ("-- --status", "echo alpha two --status"),
    ] {
        let entries = report(&command(&dir, &format!("history --json {args}")));
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["entry"], expected);
    }
}

#[test]
fn doctor_display_uses_child_environment_without_changing_it() {
    let dir = tempfile::tempdir().unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("wayland-7")).unwrap();
    let env = [
        (OsStr::new("XDG_RUNTIME_DIR"), dir.path().as_os_str()),
        (OsStr::new("XDG_SESSION_TYPE"), OsStr::new("tty")),
    ];
    let run = |script| run_with_env(&dir, &["-c", script], &env);
    let output = run("doctor display; echo \"after=${WAYLAND_DISPLAY:-unset}\"");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("warn") && text.contains("export WAYLAND_DISPLAY=wayland-7"),
        "{text}"
    );
    assert_eq!(text.lines().last(), Some("after=unset"));
    let missing = report(&run("doctor display --json"));
    assert_eq!(missing["section"], "display");
    assert_eq!(missing["details"]["session_type"], "tty");
    assert_eq!(missing["details"]["status"], "missing");
    let summary = report(&run("doctor --json"));
    assert_eq!(summary["details"]["display"], missing["details"]);
    let configured = report(&run("export DISPLAY=:42; doctor display --json"));
    assert_eq!(configured["details"]["display"], ":42");
    assert_eq!(configured["details"]["status"], "configured");
    assert!(configured["details"]["suggestion"].is_null());
}

#[test]
fn discovery_matches_alias_builtin_lisp_and_path_order() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config/dogesh/config.lisp");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        config,
        r#"(alias "cd" "echo alias")
(fn probe () (print "from-lisp"))"#,
    )
    .unwrap();
    for bin in ["first", "second"] {
        std::fs::create_dir(dir.path().join(bin)).unwrap();
        for name in ["probe", "cd"] {
            let file = dir.path().join(bin).join(name);
            std::fs::write(&file, format!("#!/bin/sh\necho {bin}\n")).unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let out = run_with_env(
        &dir,
        &[
            "-c",
            "command -v cd probe; type -a cd probe; command cd . && /bin/echo ok; probe; command probe; command -v ./first/probe",
        ],
        &[("PATH".as_ref(), "first:second".as_ref())],
    );
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "alias cd='echo alias'\nprobe\ncd is aliased to 'echo alias'\ncd is a shell builtin\ncd is first/cd\ncd is second/cd\nprobe is an exported Lisp function\nprobe is first/probe\nprobe is second/probe\nok\nfrom-lisp\nfirst\n./first/probe\n"
    );
}

#[test]
fn no_config_and_check_skip_user_startup_and_check_never_executes() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config/dogesh/config.lisp");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, r#"(alias "hello" "echo loaded")"#).unwrap();
    assert_eq!(command(&dir, "hello").stdout, b"loaded\n");
    let clean = run(
        &dir,
        &["--no-config", "-c", "command -v hello || echo clean"],
    );
    assert!(clean.status.success(), "{clean:?}");
    assert_eq!(clean.stdout, b"clean\n");
    std::fs::write(config, "(unknown-fixture-function)").unwrap();
    let valid = "echo $(echo sub > sub) > out; (echo group > group); cat <(echo proc > proc)";
    let out = run(&dir, &["--check", "-c", valid]);
    assert!(
        out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(),
        "{out:?}"
    );
    for name in ["sub", "out", "group", "proc"] {
        assert!(!dir.path().join(name).exists());
    }
    std::fs::write(
        dir.path().join("input.dsh"),
        "echo ok\ncat <<EOF\necho body\nEOF\n",
    )
    .unwrap();
    let bad = run(&dir, &["--check", "input.dsh"]);
    assert_eq!(bad.status.code(), Some(2));
    let msg = String::from_utf8_lossy(&bad.stderr);
    assert!(
        msg.contains("input.dsh:2:5") && msg.contains("printf"),
        "{msg}"
    );
    assert!(bad.stdout.is_empty());
}

#[test]
fn check_stdin_and_compatibility_guidance() {
    for (script, location, hint) in [
        ("echo ok\n  set -eu\n", "2:7", "pipefail"),
        ("echo ok\n  ! false\n", "2:3", "--allow-chat"),
        ("echo ok\n!& task", "2:1", "interactive terminal"),
        ("echo ok\n(foo) > f; (x) > g", "2:1", "standalone"),
        ("echo ok\n(set -e)", "2:6", "pipefail"),
        ("echo ok\nset -e \"$args\"", "2:5", "pipefail"),
        ("echo ok\n(echo a) > out", "2:1", "standalone"),
        ("echo ok\n  if true; then echo yes; fi\n", "2:3", "bash"),
        ("echo ok\n  time -p if(false)\n", "2:11", "keyword `if`"),
        (
            "true && ! time -p backup()\n",
            "1:19",
            "function definition",
        ),
        ("echo $(time while false)", "1:13", "keyword `while`"),
        ("echo ok\necho あ |\n", "2:8", "help syntax"),
    ] {
        let out =
            common::run_dsh_with_input(["--check"], Some(script.as_bytes()), DEFAULT_CASE_TIMEOUT);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let msg = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.stdout.is_empty() && msg.contains(location) && msg.contains(hint),
            "{msg}"
        );
    }
    let out = common::run_command("help syntax; help compatibility");
    let text = String::from_utf8_lossy(&out.stdout);
    for item in [
        "--check",
        "--no-config",
        "command -v",
        "type -a",
        "--allow-chat",
        "pipefail",
    ] {
        assert!(text.contains(item), "{text}");
    }
}

#[test]
fn check_handles_continuations_without_creating_state() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(&dir, &["--check", "-c", "echo ok\n echo \\\n  ${#v}"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("-c:3:3:"),
        "{out:?}"
    );
    let valid = run(
        &dir,
        &[
            "--check",
            "-c",
            "echo '<<' $((2 << 1)) # <<END\nset -x KEY \"$value\"",
        ],
    );
    assert!(valid.status.success(), "{valid:?}");
    assert!(!dir.path().join("state/dogesh/debug.log").exists());
}

#[test]
fn command_queries_preserve_status_and_only_report_executables() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("not-executable"), "text").unwrap();
    let out = command(&dir, "command -v cd ./not-executable");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(out.stdout, b"cd\n");
    assert!(out.stderr.is_empty());
    let script = dir.path().join("exit-code");
    std::fs::write(&script, "#!/bin/sh\nexit 42\n").unwrap();
    std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = command(
        &dir,
        "command -V cd; command -v cd | cat; command command -- ./exit-code",
    );
    assert_eq!(out.status.code(), Some(42), "{out:?}");
    assert_eq!(out.stdout, b"cd is a shell builtin\ncd\n");
}

#[test]
fn check_keeps_nested_quoted_lines_together() {
    let grouped = b"echo \"$((echo one); echo two)\"\n| cat\necho \"$((echo one # don't\n); echo two)\"\n| cat\n";
    let out = common::run_dsh_with_input(["--check"], Some(grouped), DEFAULT_CASE_TIMEOUT);
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");

    let pid = b"echo \"$$(\"\n| cat\necho \"$${\"\n| cat\n";
    let out = common::run_dsh_with_input(["--check"], Some(pid), DEFAULT_CASE_TIMEOUT);
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");

    let script = "echo \"$(echo \"start\n! literal\nend\")\"\n";
    let out =
        common::run_dsh_with_input(["--check"], Some(script.as_bytes()), DEFAULT_CASE_TIMEOUT);
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");

    let invalid = format!("{script}set -e\n");
    let out =
        common::run_dsh_with_input(["--check"], Some(invalid.as_bytes()), DEFAULT_CASE_TIMEOUT);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("stdin:4:5:"),
        "{out:?}"
    );
}

#[test]
fn check_smart_pipe_uses_logical_lines_and_original_columns() {
    let dir = tempfile::tempdir().unwrap();
    for text in ["| cat", "  | cat | cat", "|", "| cat; (echo ok)"] {
        let out = run(&dir, &["--check", "-c", text]);
        assert!(out.status.success(), "{out:?}");
    }
    let script = "echo hi\n  | cat > unseen\n  | echo あ &&\n  echo ok\n";
    std::fs::write(dir.path().join("smart.dsh"), script).unwrap();
    let out = run(&dir, &["--check", "smart.dsh"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!dir.path().join("unseen").exists());
    let out =
        common::run_dsh_with_input(["--check"], Some(script.as_bytes()), DEFAULT_CASE_TIMEOUT);
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
    let out = common::run_dsh_with_input(
        ["--check"],
        Some(b"echo hi\n  | cat <<EOF\n"),
        DEFAULT_CASE_TIMEOUT,
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("stdin:2:9:"),
        "{out:?}"
    );
    for invalid in ["|| cat", "|> cat"] {
        let out = run(&dir, &["--check", "-c", invalid]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    let out = run(&dir, &["--check", "-c", "| (echo ok)"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(
        message.contains("-c:1:3:") && message.contains("smart pipe"),
        "{out:?}"
    );
}

#[test]
fn command_pipeline_uses_builtin_policy_even_with_same_name_lisp() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config/dogesh/config.lisp");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, r#"(fn cd () (print "shadow"))"#).unwrap();
    let out = command(&dir, "command cd . | cat");
    assert!(
        out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(),
        "{out:?}"
    );
}

#[test]
fn check_keeps_chat_markers_and_control_words_in_their_syntactic_context() {
    let dir = tempfile::tempdir().unwrap();
    for text in [
        "true || !echo test",
        "echo ok; !echo test",
        "echo ok; '!' false",
        r"echo ok; \! false",
        "echo ok; command ! false",
        "test ! -f file && echo !",
        "| !echo test",
        "echo \"!foo\"",
        "echo time -p if while(false)",
        "time -p printf if",
        "time 'if' false",
        r"\time if false",
        "time if$(echo suffix)",
    ] {
        let out = run(&dir, &["--check", "-c", text]);
        assert!(out.status.success(), "{out:?}");
    }
}

#[test]
fn check_reports_ambiguous_shell_syntax_at_the_command_or_assignment() {
    let dir = tempfile::tempdir().unwrap();
    for (script, expected) in [
        (
            "echo 文; [[ -d . ]] || echo ELSE",
            "1:9: syntax error: unsupported [[",
        ),
        (
            "echo OK\nexport names=(printf doge)",
            "2:8: syntax error: unsupported array",
        ),
        (
            "false && names=(printf doge)",
            "1:10: syntax error: unsupported array",
        ),
        (
            "names+=(printf doge)",
            "1:1: syntax error: unsupported array",
        ),
        (
            "declare -a names=(printf doge)",
            "1:12: syntax error: unsupported array",
        ),
        (
            "'export' names=(printf doge)",
            "1:10: syntax error: unsupported array",
        ),
        (
            "names[1]=(printf doge)",
            "1:1: syntax error: unsupported array",
        ),
        (
            "names=(printf doge)#tail",
            "1:1: syntax error: unsupported array",
        ),
        ("time -p [[ -d . ]]", "1:9: syntax error: unsupported [["),
        ("true; ! [[ -d . ]]", "1:9: syntax error: unsupported [["),
        (
            "true && ! false",
            "1:9: syntax error: unsupported shell negation",
        ),
        (
            "echo 文; !(true)",
            "1:9: syntax error: unsupported shell negation",
        ),
        (
            "time -p ! false",
            "1:9: syntax error: unsupported shell negation",
        ),
        (
            "echo $(! false)",
            "1:8: syntax error: unsupported shell negation",
        ),
        ("echo x; [[( -d . ) ]]", "1:9: syntax error: unsupported [["),
        ("a[1 + 1]=(echo x)", "1:1: syntax error: unsupported array"),
        ("a+=1 b=(echo x)", "1:6: syntax error: unsupported array"),
        ("(names=())", "1:2: syntax error: unsupported array"),
        (
            r#"echo "$(names=())""#,
            "1:9: syntax error: unsupported array",
        ),
        ("cat <(names=())", "1:7: syntax error: unsupported array"),
        (
            "a[off[i]+1]=(echo x)",
            "1:1: syntax error: unsupported array",
        ),
        ("a[1 & 1]=(echo x)", "1:1: syntax error: unsupported array"),
        (
            "a[$(true; echo 1)]=ok names=(x)",
            "1:1: syntax error: unsupported array",
        ),
        (
            "a[1 +\n1]=2 names=(x)",
            "1:1: syntax error: unsupported array",
        ),
        (
            "time FOO=bar names=()",
            "1:14: syntax error: unsupported array",
        ),
    ] {
        let output = run(&dir, &["--check", "-c", script]);
        assert_eq!(output.status.code(), Some(2));
        let err = String::from_utf8_lossy(&output.stderr);
        assert!(err.contains(expected), "{err}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn unset_removes_inherited_values_and_invalidates_path_lookup() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("child.sh"),
        r#"echo "child:${STARTUP_TEST-missing}""#,
    )
    .unwrap();
    std::os::unix::fs::symlink("/bin/sh", dir.path().join("dogesh_fake_shell")).unwrap();
    let output = run_with_env(
        &dir,
        &[
            "-c",
            r#"unset STARTUP_TEST
echo "${STARTUP_TEST-missing}"
/bin/sh child.sh
command -v dogesh_fake_shell > /dev/null && echo found
unset PATH
command -v dogesh_fake_shell || echo gone"#,
        ],
        &[
            (OsStr::new("STARTUP_TEST"), OsStr::new("old")),
            (
                OsStr::new("PATH"),
                std::env::join_paths([
                    dir.path(),
                    std::path::Path::new("/bin"),
                    std::path::Path::new("/usr/bin"),
                ])
                .unwrap()
                .as_os_str(),
            ),
        ],
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "missing\nchild:missing\nfound\ngone\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}
#[test]
fn private_mode_isolates_timing_and_logs_including_internal_helpers() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data/dogesh");
    std::fs::create_dir_all(&data).unwrap();
    let timing = data.join("timing.json");
    std::fs::write(&timing, "saved statistics").unwrap();
    let output = run_with_env(
        &dir,
        &[
            "--private",
            "--no-config",
            "-c",
            "echo $(printf private-test)",
        ],
        &[(OsStr::new("DOGESH_LOG"), OsStr::new("debug"))],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"private-test\n");
    for script in ["timing --clear", "(timing --clear)"] {
        let denied = run(&dir, &["-P", "-c", script]);
        assert!(!denied.status.success(), "{denied:?}");
        assert!(
            String::from_utf8_lossy(&denied.stderr).contains("private"),
            "{denied:?}"
        );
    }
    assert_eq!(std::fs::read(&timing).unwrap(), b"saved statistics");
    assert!(!dir.path().join("state/dogesh/debug.log").exists());
    assert!(!history_path(&dir).exists());
    let conflict = run(&dir, &["--private", "--notebook", "record.md"]);
    assert_eq!(conflict.status.code(), Some(2));
    assert!(!dir.path().join("record.md").exists());
}
