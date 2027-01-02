//! Noninteractive output remains byte-exact across capture and redirection.
mod common;

use common::process::{DEFAULT_CASE_TIMEOUT, spawn_dsh_unlocked};

#[test]
fn inserted_saved_words_round_trip_in_dogesh() {
    let words = ["printf", "<%s>\\n", "ends\\", "\\'quote", "\\\\", ""].map(String::from);
    let script = dsh_types::text::saved_shell_command(&words);
    let result = common::run_dsh(["-c", &script], DEFAULT_CASE_TIMEOUT);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"<ends\\>\n<\\'quote>\n<\\\\>\n<>\n");
}

#[test]
fn groups_pipes_and_process_substitution_preserve_binary_output() {
    let script = r"(printf 'x\000\377'); printf 'a\000\377' | cat; cat <(printf 'b\000\377')";
    let output = common::run_dsh(["-c", script], DEFAULT_CASE_TIMEOUT);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"x\0\xffa\0\xffb\0\xff");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn external_output_preserves_bytes_and_streams() {
    let _guard = common::serial_guard();
    let cases: &[(&str, &[u8], &[u8])] = &[
        ("{{SH}} -c 'printf abc'", b"abc", b""),
        ("{{SH}} -c 'printf err >&2'", b"", b"err"),
        ("{{SH}} -c 'printf out; printf err >&2'", b"out", b"err"),
        (
            "{{SH}} -c 'printf \"a\\000\\377\\nlast\"'",
            b"a\0\xff\nlast",
            b"",
        ),
        ("{{SH}} -c 'printf \"e\\000\\377\" >&2'", b"", b"e\0\xff"),
        (
            "{{SH}} -c 'printf out; printf err >&2' 2>&1",
            b"outerr",
            b"",
        ),
        (
            "{{SH}} -c 'printf out; printf err >&2' > result; cat result",
            b"out",
            b"err",
        ),
        ("{{SH}} -c 'printf abc' | cat", b"abc", b""),
        (
            "{{SH}} -c 'printf out; printf err >&2' & wait",
            b"out",
            b"err",
        ),
    ];
    for (script, stdout, stderr) in cases {
        // Use a file-backed helper so the default safety policy does not
        // require confirmation for a nested string-evaluation command.
        let (source, suffix) = script
            .strip_prefix("{{SH}} -c '")
            .unwrap()
            .rsplit_once('\'')
            .unwrap();
        let script = format!(
            "printf '%s' '{source}' > emit.sh; {} emit.sh{suffix}",
            common::sh_path()
        );
        let output = spawn_dsh_unlocked(["-c", &script], None)
            .wait(DEFAULT_CASE_TIMEOUT)
            .expect("bounded command completion");
        assert!(output.status.success(), "{script}: {output:?}");
        assert_eq!(output.stdout, *stdout, "stdout for {script}");
        assert_eq!(output.stderr, *stderr, "stderr for {script}");
    }
}

fn large_alias() -> (String, String) {
    let value = "x".repeat(100_000);
    (
        format!("alias probe={value}; "),
        format!("probe='{value}'\n"),
    )
}

#[test]
fn parent_builtin_large_output_and_history_are_exact() {
    let _guard = common::serial_guard();
    let (setup, expected) = large_alias();
    let script = format!("{setup}alias probe; printf '%s' \"$OUT\"");
    let output = spawn_dsh_unlocked(["-c", &script], None)
        .wait(DEFAULT_CASE_TIMEOUT)
        .expect("parent builtin must not block on its own capture pipe");
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(output.stdout, expected.repeat(2).as_bytes());
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

#[test]
fn parent_builtin_large_output_preserves_redirect_and_pipeline() {
    let _guard = common::serial_guard();
    let (setup, expected) = large_alias();
    for suffix in ["alias probe > result; cat result", "alias probe | cat"] {
        let script = format!("{setup}{suffix}");
        let output = spawn_dsh_unlocked(["-c", &script], None)
            .wait(DEFAULT_CASE_TIMEOUT)
            .expect("redirected and pipeline builtin output must complete");
        assert!(output.status.success(), "{suffix}: {:?}", output.stderr);
        assert_eq!(output.stdout, expected.as_bytes(), "{suffix}");
        assert!(output.stderr.is_empty(), "{suffix}: {:?}", output.stderr);
    }
}

#[test]
fn repeated_parent_builtin_capture_releases_fds_and_keeps_parent_state() {
    let _guard = common::serial_guard();
    let (setup, expected) = large_alias();
    let script = format!(
        "{setup}{}export CAPTURE_KEEP=kept; cd ..; alias after=parent; alias after; echo $CAPTURE_KEEP; pwd",
        "alias probe; ".repeat(80),
    );
    let child = common::process::spawn_dsh_unlocked_with_nofile_limit(["-c", &script], None, 64);
    let expected_cwd = child.workdir().parent().unwrap().canonicalize().unwrap();
    let output = child
        .wait(DEFAULT_CASE_TIMEOUT)
        .expect("repeated captures must release readers and wake descriptors");
    assert!(output.status.success(), "{:?}", output.stderr);
    let expected = format!(
        "{}after='parent'\nkept\n{}\n",
        expected.repeat(80),
        expected_cwd.display(),
    );
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

#[test]
fn piped_input_mode_writes_no_terminal_control_sequences() {
    let _guard = common::serial_guard();
    let output = spawn_dsh_unlocked(Vec::<String>::new(), Some("echo hi\n"))
        .wait(DEFAULT_CASE_TIMEOUT)
        .expect("bounded piped-input completion");
    assert!(output.status.success(), "{output:?}");
    // Pipe mode never enables bracketed paste, so it must not disable it
    // either: the escape would end up in whatever consumes stdout.
    assert_eq!(output.stdout, b"hi\n");
}

#[test]
fn piped_unsupported_control_cannot_run_its_body_as_standalone_commands() {
    for (header, end) in [
        ("if false; then", "fi"),
        ("time if false", "fi"),
        ("time -p -- ! while false; do", "done"),
        ("echo prefix; ! until(true); do", "done"),
        ("time -p function demo", ""),
        ("time -p function demo() if false; then", "fi"),
        ("time if(false)then if false; then true; fi", "fi"),
        ("time if time -p(false) then if false; then true; fi", "fi"),
        (
            "time if time -p --(false) then if false; then true; fi",
            "fi",
        ),
        ("time for x do while false; do true; done", "done"),
        ("time select x do while false; do true; done", "done"),
        ("time for x in a; do { echo hi; }", "done"),
        (
            "time if false; then true; elif(false) then if false; then true; fi",
            "fi",
        ),
        ("time while (false) do while false; do true; done", "done"),
        ("time if false; then echo $(true) fi", "fi"),
        ("time if false; then echo (true) fi", "fi"),
        ("time()", ""),
        ("time -p time()", ""),
        ("for((;;)); do", "done"),
        ("if false; then time if true; then echo inner; fi", "fi"),
        ("for x in one; do", "done"),
        ("while false; do", "done"),
        ("until true; do", "done"),
        ("select x in one; do", "done"),
        ("case name in", "esac"),
        ("function demo {", "}"),
        ("demo()", ""),
        ("pkg.run()", ""),
        ("日本語 ()", ""),
        ("123()", ""),
        ("first() (echo hi); backup-db()", ""),
        ("first() (echo hi); demo()", ""),
        ("if true; then echo hi; fi; demo ()", ""),
        ("demo ( ) # not invoked", ""),
        ("demo(\n)", ""),
        ("demo() while false; do", "done"),
        ("if false; then )", "fi"),
        ("echo prefix; if false; then # fi", "fi"),
        ("if false; then echo 'fi'", "fi"),
        ("if false; then echo $(fi)", "fi"),
        ("if false; then if false; then echo inner; fi", "fi"),
        ("if if true; then false; fi; then", "fi"),
        ("if false; then X=1 fi", "fi"),
        ("if false; then >/dev/null fi", "fi"),
        ("if false; then { if true; then echo inner; fi; }", "fi"),
        ("> redirect X=value for x in one; do", "done"),
        ("case x in x) echo esac ;;", "esac"),
        ("time case x in x) echo esac ;;&", "esac"),
        ("time case x in x) echo esac ;& if) echo esac", "esac"),
        ("function demo { echo '}'", "}"),
    ] {
        let input = format!("echo before\n{header}\necho BODY\n{end}\necho AFTER\n");
        let output = common::run_dsh_with_input(
            std::iter::empty::<&str>(),
            Some(input.as_bytes()),
            DEFAULT_CASE_TIMEOUT,
        );
        assert_eq!(output.status.code(), Some(1), "{header}: {output:?}");
        assert_eq!(output.stdout, b"before\n", "{header}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("syntax error"));
    }
}

#[test]
fn piped_command_failure_and_control_words_as_data_still_continue() {
    let output = common::run_dsh_with_input(
        std::iter::empty::<&str>(),
        Some(b"false &&\necho skipped\necho if then fi\necho AFTER\n"),
        DEFAULT_CASE_TIMEOUT,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"if then fi\nAFTER\n");
}

#[test]
fn piped_complete_rejected_statements_allow_recovery() {
    for line in [
        "case x in x) echo hello ;; esac",
        "case x in x) echo hello ;; if) echo true ;; esac",
        "case x in esac",
        "time case x in x) esac",
        "time case x in (x) esac",
        "time case x in x) echo hi ;;& esac",
        "time case x in x) echo hi ;& if) echo next ;; esac",
        "function demo { echo hi; }",
        "demo() { echo hi; }",
        "demo() (echo hi)",
        "demo() if true; then echo hi; fi",
        "time -p if(false); then echo hi; fi",
        "time if false; then (true) fi",
        "time if false; then !(true) fi",
        "time for x do (true) done",
        "time select x do (true) done",
        "time for x in do while; do true; done",
        "time for x in a; { echo hi; }",
        "time for ((;;)) { echo hi; }",
        "time select x in a; { echo hi; }",
        "time for x in a; do { echo hi; } done",
        "time if false; then if true; then echo inner; fi fi",
        "time if(false)then(true)fi",
        "time -p function f() (true)",
        "time -p function f() if true; then echo hi; fi",
        "function f while (false) do (true) done",
        "true && ! time demo() (echo hi)",
        "if if true; then false; fi; then echo hi; fi",
    ] {
        let input = format!("{line}\necho AFTER\n");
        let output = common::run_dsh_with_input(
            std::iter::empty::<&str>(),
            Some(input.as_bytes()),
            DEFAULT_CASE_TIMEOUT,
        );
        assert!(output.status.success(), "{line}: {output:?}");
        assert_eq!(output.stdout, b"AFTER\n", "{line}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("syntax error"));
    }
}

#[test]
fn unreadable_piped_input_fails_and_stops_the_script() {
    for input in [
        b"echo before\n\xff\necho after\n".as_slice(),
        b"echo before\necho 'unfinished\n\xff\necho after\n",
    ] {
        let output = common::run_dsh_with_input(
            std::iter::empty::<&str>(),
            Some(input),
            DEFAULT_CASE_TIMEOUT,
        );
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert_eq!(output.stdout, b"before\n");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Error reading input:"), "{stderr}");
        assert!(!stderr.contains("Error executing"), "{stderr}");
    }
}

#[test]
fn piped_eof_preserves_async_output() {
    let output = common::run_dsh_with_input(
        std::iter::empty::<&str>(),
        Some(b"sleep 0.2 && echo late &\n"),
        DEFAULT_CASE_TIMEOUT,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"late\n");
}

#[test]
fn piped_input_releases_output_consumers_only_on_normal_exit() {
    let dir = tempfile::tempdir().unwrap();
    let consumer = dir.path().join("consumer.sh");
    // The shell sends its own PID through the substitution. A surviving
    // consumer can print only after that parent has been reaped.
    std::fs::write(
        &consumer,
        r#"read -r parent || exit 1
i=0
while kill -0 "$parent" 2>/dev/null; do
    i=$((i+1))
    [ "$i" -lt 100 ] || exit 1
    sleep 0.05
done
echo consumer-tail
"#,
    )
    .unwrap();
    let command = format!("echo $$ > >(sh '{}')\n", consumer.display());
    for (suffix, status, stdout) in [
        (b"".as_slice(), 0, b"consumer-tail\n".as_slice()),
        (b"\xff\n".as_slice(), 1, b"".as_slice()),
    ] {
        let input = [command.as_bytes(), suffix].concat();
        let output = common::run_dsh_with_input(
            std::iter::empty::<&str>(),
            Some(&input),
            DEFAULT_CASE_TIMEOUT,
        );
        assert_eq!(output.status.code(), Some(status), "{output:?}");
        assert_eq!(output.stdout, stdout, "{output:?}");
        if status != 0 {
            assert!(String::from_utf8_lossy(&output.stderr).contains("Error reading input:"));
        }
    }
}

#[test]
fn piped_script_does_not_start_the_interactive_cron_runner() {
    let output = common::run_dsh_with_input(
        Vec::<String>::new(),
        Some(b"test ! -e \"$XDG_STATE_HOME/dogesh/cron/jobs.sqlite3\"\n"),
        DEFAULT_CASE_TIMEOUT,
    );
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn piped_session_skips_completion_runtime_and_keeps_shell_state() {
    let output = common::run_dsh_with_input(
        ["--no-config"],
        Some(b"alias probe='echo ready'\nprobe\ndoctor perf --json\nexit 17\necho unexpected\n"),
        DEFAULT_CASE_TIMEOUT,
    );
    assert_eq!(output.status.code(), Some(17), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut lines = stdout.lines();
    assert_eq!(lines.next(), Some("ready"));
    let report: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    assert_eq!(
        report["details"]["completion"][0],
        "completion-cache runtime inactive"
    );
    assert_eq!(lines.next(), None);
}

#[test]
fn short_piped_cd_persists_the_visit_once() {
    let _guard = common::serial_guard();
    let result = spawn_dsh_unlocked(["--no-config"], Some("cd ../home\n"))
        .wait_keep_dirs(DEFAULT_CASE_TIMEOUT)
        .expect("short script should exit");
    assert!(result.output.status.success(), "{:?}", result.output);
    let root = result.workdir.parent().unwrap();
    let home = root.join("home").canonicalize().unwrap();
    let db = rusqlite::Connection::open(root.join("data/dogesh/dsh_directory_history.db")).unwrap();
    let visits: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM directory_visits WHERE path = ?1",
            [home.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(visits, 1);
}

#[test]
fn multiline_script_keeps_literal_lines_and_stops_at_the_closing_quote() {
    let body = "first  \r\n  あ\r\n\r\n!& literal\r\n# still quoted\r\nlast";
    let script = format!("  echo \"{body}\"\r\necho done");
    for (args, expected) in [
        (
            ["--no-config"],
            format!("{}\ndone\n", body.replace("\r\n", "\n")),
        ),
        (["--check"], String::new()),
    ] {
        let output =
            common::run_dsh_with_input(args, Some(script.as_bytes()), DEFAULT_CASE_TIMEOUT);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, expected.as_bytes());
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}
