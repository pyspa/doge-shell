mod common;

#[test]
fn capture_suffix_updates_output_history() {
    let output = common::run_interactive(&["echo hello-capture |>", "| cat"]);
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let occurrences = stdout.matches("hello-capture").count();
    assert!(
        occurrences >= 2,
        "Expected captured output to be reusable via smart pipe. Output:\n{}",
        stdout
    );
}

#[test]
fn struct_pipe_chains_lisp_expressions() {
    let output = common::run_interactive(&[
        "echo '[{\"a\":1},{\"a\":2}]' |: (json-parse $_) |: (table-count $_)",
    ]);
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.lines().any(|line| line.trim() == "2"),
        "Expected struct pipe to print table count result. Output:\n{}",
        stdout
    );
    assert!(
        !stdout.contains("[{\"a\":1},{\"a\":2}]"),
        "Raw command stdout should not be printed for struct pipe. Output:\n{}",
        stdout
    );
}

/// A malformed `|:` DSL stage used to be a parse-time `Result::Err` that
/// discarded every job already built for the same `;`-joined line -- so one
/// typo in a later command's `|:` silently ate the earlier, perfectly valid
/// commands too. It must now fail only its own job, at run time.
#[test]
fn a_malformed_struct_pipe_does_not_take_down_earlier_commands_on_the_same_line() {
    let output =
        common::run_interactive(&["echo line-one ; echo line-two |: frobnicate ; echo line-three"]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("line-one"),
        "Expected the command before the bad |: to still run. Output:\n{}",
        stdout
    );
    assert!(
        stdout.contains("line-three"),
        "Expected the command after the bad |: to still run. Output:\n{}",
        stdout
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Struct pipe error") && stderr.contains("frobnicate"),
        "Expected the bad |: stage to still report an error. Stderr:\n{}",
        stderr
    );
}

#[test]
fn structured_go_test_events_keep_stdout_stderr_and_exit_status_separate() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("events.sh");
    std::fs::write(&fixture, r#"printf '%s\n' '{"Action":"run","Package":"p"}' '' '{"Action":"pass","Package":"p","Test":"TestOK"}'
echo diagnostic >&2
if [ "$1" = 7 ]; then
    printf '%s\n' '{"Action":"fail","Package":"p","Test":"TestBad"}' '{"Action":"fail","Package":"p"}'
fi
exit "$1"
"#).unwrap();
    for (code, expected) in [
        (0, serde_json::json!([])),
        (
            7,
            serde_json::json!([{"Package":"p","Test":"TestBad"},{"Package":"p"}]),
        ),
    ] {
        let result = common::run_command(&format!(
            "sh '{}' {code} |: from-jsonl | where Action is fail | select Package Test | to-json",
            fixture.display()
        ));
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        assert_eq!(result.stderr, b"diagnostic\n");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap(),
            expected
        );
    }
}

#[test]
fn structured_invalid_input_never_prints_data_or_partial_results() {
    for (script, diagnostic) in [
        ("echo 'private' |: from-json", "JSON"),
        ("echo 'private' |: from-json | count |>", "JSON"),
        ("printf 'private,private\\n1,2\\n' |: from-csv", "CSV"),
        ("printf 'a,b\\nprivate\\n' |: from-csv", "CSV"),
        (
            r#"printf '{"x":"private"}\n  \n[]\n' |: from-jsonl | count"#,
            "line 3",
        ),
        (
            r#"printf '{"x":"private"}\n{"x":' |: from-jsonl | count"#,
            "line 2",
        ),
        (r#"echo '{"x":"private"} {}' |: from-jsonl"#, "line 1"),
        ("echo 'false' |: from-jsonl", "line 1"),
    ] {
        let result = common::run_command(script);
        assert!(!result.status.success(), "{script}");
        assert!(result.stdout.is_empty(), "{result:?}");
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(
            stderr.contains(diagnostic) && !stderr.contains("private"),
            "{stderr}"
        );
    }
}

#[test]
fn structured_readers_only_accept_the_first_stage_and_no_arguments() {
    for stages in [
        "from-json extra",
        "from-json extra |>",
        "head | from-json |>",
        "head | from-csv",
        "from-json | from-jsonl",
        "from-json |: from-json",
        "(json-parse $_) |: from-csv",
        "from-json |: select missing",
        "from-json |",
    ] {
        let result = common::run_command(&format!(r#"echo '{{"x":"private"}}' |: {stages}"#));
        assert!(!result.status.success(), "{stages}");
        assert!(result.stdout.is_empty(), "{stages}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("Struct pipe error"),
            "{result:?}"
        );
    }
}

#[test]
fn structured_reader_skips_schema_argument_injection() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let docker = dir.path().join("docker");
    std::fs::write(
        &docker,
        "#!/bin/sh\n[ \"$#\" = 1 ] && [ \"$1\" = ps ] || exit 9\nprintf 'name,n\\na,3\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let result = common::run_command(&format!("'{}' ps |: from-csv | sum n", docker.display()));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"3\n");
    assert!(result.stderr.is_empty());
}

#[test]
fn structured_input_rejects_overflow_instead_of_using_a_valid_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("input.json");
    let mut data = vec![b' '; 8 * 1024 * 1024];
    data[..2].copy_from_slice(b"[]");
    for (extra, expected) in [(0, true), (1, false), (256 * 1024, false)] {
        data.resize(8 * 1024 * 1024 + extra, b' ');
        std::fs::write(&file, &data).unwrap();
        let result = common::run_command(&format!("cat '{}' |: from-json | count", file.display()));
        assert_eq!(result.status.success(), expected, "{result:?}");
        if expected {
            assert_eq!(result.stdout, b"0\n");
        } else {
            assert!(result.stdout.is_empty());
            assert!(String::from_utf8_lossy(&result.stderr).contains("8 MiB"));
        }
    }
}

#[test]
fn structured_reader_capture_stores_transformed_output() {
    let output = common::run_interactive(&[
        r#"echo '{"name":"private","n":12345}' |: from-json | sum n |>"#,
        "| cat",
    ]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout.lines().filter(|s| s.trim() == "12345").count(),
        2,
        "{stdout}"
    );
    assert!(!stdout.contains("private"));
}

#[path = "special_pipes/output_failure.rs"]
mod output_failure;
