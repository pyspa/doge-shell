use super::*;
use crate::test_support::TestShellProxy;
use dsh_types::command_block::{AiWatchSummary, CommandBlock};
use dsh_types::observed_output::{ObservedOutput, ObservedOutputSnapshot};

fn blocks_proxy(blocks: Vec<CommandBlock>) -> TestShellProxy {
    TestShellProxy {
        current_dir: "/tmp".into(),
        command_blocks: blocks,
        confirm_result: true,
        ai_response: Some("explained".to_string()),
        ..TestShellProxy::default()
    }
}

fn block(command: &str, exit_code: i32, watched: bool) -> CommandBlock {
    let summary =
        watched.then(|| AiWatchSummary::new(None, "completed".into(), "watch summary".into()));
    let mut block = CommandBlock::new(command.into(), None, exit_code, 42, &[], summary);
    block.stdout = "hello".to_string();
    block
}

fn block_with_streams(command: &str, stdout: &str, stderr: &str) -> CommandBlock {
    let mut block = block(command, 0, false);
    block.stdout = stdout.to_string();
    block.stderr = stderr.to_string();
    block
}

fn run_with_observer(
    argv: Vec<String>,
    proxy: &mut dyn ShellProxy,
) -> (ExitStatus, ObservedOutputSnapshot) {
    let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let observer = ObservedOutput::shared(4096);
    ctx.output_observer = Some(observer.clone());

    let status = command(&ctx, argv, proxy);
    let snapshot = observer.lock().unwrap().snapshot();
    (status, snapshot)
}

#[test]
fn parse_tui_subcommand() {
    for name in ["tui", "browse"] {
        assert_eq!(
            parse_options(&[name.to_string()]).unwrap(),
            BlocksOptions {
                mode: BlocksMode::Tui
            },
            "`blocks {name}` should open the browser"
        );
    }
}

#[test]
fn parse_tui_rejects_extra_arguments() {
    assert!(parse_options(&["tui".to_string(), "3".to_string()]).is_err());
}

fn args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

#[test]
fn parse_export_selections() {
    assert_eq!(
        parse_options(&args(&["export"])).unwrap().mode,
        BlocksMode::Export {
            selection: ExportSelection::Last(1),
            output: None,
            ai: false,
            title: None,
        }
    );
    assert_eq!(
        parse_options(&args(&[
            "export", "--range", "2..5", "-o", "rb.md", "--title", "Deploy", "--ai"
        ]))
        .unwrap()
        .mode,
        BlocksMode::Export {
            selection: ExportSelection::Range(2, 5),
            output: Some("rb.md".to_string()),
            ai: true,
            title: Some("Deploy".to_string()),
        }
    );
    assert_eq!(
        parse_options(&args(&["export", "--ids", "3, 7,9"]))
            .unwrap()
            .mode,
        BlocksMode::Export {
            selection: ExportSelection::Ids(vec![3, 7, 9]),
            output: None,
            ai: false,
            title: None,
        }
    );
}

#[test]
fn parse_export_rejects_bad_input() {
    assert!(parse_options(&args(&["export", "--range", "5..2"])).is_err());
    assert!(parse_options(&args(&["export", "--range", "abc"])).is_err());
    assert!(parse_options(&args(&["export", "--ids", ""])).is_err());
    assert!(parse_options(&args(&["export", "--ids", "x"])).is_err());
    assert!(parse_options(&args(&["export", "--range", "1..2", "--ids", "1"])).is_err());
    assert!(parse_options(&args(&["export", "-o"])).is_err());
    assert!(parse_options(&args(&["export", "--bogus"])).is_err());
}

fn export_fixture() -> Vec<CommandBlock> {
    // Newest-first, as `get_command_blocks` returns them.
    let mut newest = block("cargo test", 0, false);
    newest.id = 3;
    let mut middle = block("cargo build", 0, false);
    middle.id = 2;
    let mut oldest = block("git pull", 0, false);
    oldest.id = 1;
    vec![newest, middle, oldest]
}

#[test]
fn export_selection_is_chronological() {
    let blocks = export_fixture();

    let range = select_blocks_for_export(&blocks, &ExportSelection::Range(1, 2)).unwrap();
    assert_eq!(
        range.iter().map(|b| b.command.as_str()).collect::<Vec<_>>(),
        vec!["cargo build", "cargo test"]
    );

    let last = select_blocks_for_export(&blocks, &ExportSelection::Last(2)).unwrap();
    assert_eq!(
        last.iter().map(|b| b.command.as_str()).collect::<Vec<_>>(),
        vec!["cargo build", "cargo test"]
    );

    // Ids in any order come out chronological.
    let ids = select_blocks_for_export(&blocks, &ExportSelection::Ids(vec![3, 1])).unwrap();
    assert_eq!(
        ids.iter().map(|b| b.command.as_str()).collect::<Vec<_>>(),
        vec!["git pull", "cargo test"]
    );

    assert!(select_blocks_for_export(&blocks, &ExportSelection::Range(1, 9)).is_err());
    assert!(select_blocks_for_export(&blocks, &ExportSelection::Ids(vec![42])).is_err());
    assert!(select_blocks_for_export(&[], &ExportSelection::Last(1)).is_err());
}

#[test]
fn export_writes_a_runbook_notebook_play_can_load() {
    let mut blocks = export_fixture();
    blocks[0].stdout = "progress\r\rfixture\r\n\nline".into();
    let mut proxy = blocks_proxy(blocks);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runbook.md");

    let (status, snapshot) = run_with_observer(
        args(&[
            "blocks",
            "export",
            "--range",
            "1..3",
            "-o",
            path.to_str().unwrap(),
        ]),
        &mut proxy,
    );
    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(snapshot.stdout.contains("Exported 3 block(s)"));
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("> progress\n> \n> fixture\n> \n> line\n")
    );

    // Round-trip: notebook-play must see exactly the commands, in
    // chronological order, and nothing else as executable.
    let notebook = dsh_types::notebook::Notebook::load_from_file(&path).unwrap();
    let executable: Vec<String> = notebook
        .blocks
        .iter()
        .filter(|block| {
            matches!(&block.kind, dsh_types::notebook::BlockKind::Code(lang)
                    if lang == "sh" || lang == "bash" || lang.is_empty())
        })
        .map(|block| block.raw_content())
        .collect();
    assert_eq!(executable, vec!["git pull", "cargo build", "cargo test"]);
}

#[test]
fn export_without_output_prints_markdown() {
    let mut proxy = blocks_proxy(export_fixture());
    let (status, snapshot) =
        run_with_observer(args(&["blocks", "export", "--last", "1"]), &mut proxy);
    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(snapshot.stdout.contains("## Step 1: cargo test"));
    assert!(snapshot.stdout.contains("```sh\ncargo test\n```"));
}

#[tokio::test]
async fn block_output_errors_fail_without_mutating_the_session() {
    use std::os::fd::AsRawFd;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("read-only");
    std::fs::write(&path, "").unwrap();
    let reader = std::fs::File::open(path).unwrap();
    let diagnostics = tempfile::tempfile().unwrap();
    let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    ctx.interactive = false;
    ctx.outfile = reader.as_raw_fd();
    ctx.errfile = diagnostics.as_raw_fd();
    let mut proxy = blocks_proxy(export_fixture());
    for command_line in [
        "blocks list",
        "blocks list --json",
        "blocks show 1 --stdout",
        "blocks show 1 --stderr",
        "blocks show 1",
        "blocks command 1",
        "blocks export --last 1",
        "blocks diff 1 2",
        "blocks fix 1 --json",
        "blocks explain 1",
    ] {
        let observer = ObservedOutput::shared(4096);
        ctx.output_observer = Some(observer.clone());
        let argv = command_line.split_whitespace().map(String::from).collect();
        let status = command_async(&ctx, argv, &mut proxy).await;
        assert_eq!(status, ExitStatus::ExitedWith(1), "{command_line}");
        let snapshot = observer.lock().unwrap().snapshot();
        assert!(
            snapshot.stderr.contains("blocks: write error"),
            "{command_line}: {snapshot:?}"
        );
    }
    assert_eq!(proxy.command_blocks.len(), 3);
    assert!(proxy.requested_eval.is_empty());
}

#[test]
fn numbered_descriptions_parse_and_tolerate_noise() {
    let parsed = parse_numbered_descriptions(
        "1. Pull the latest changes.\nnoise\n3) Run the tests.\n9. out of range",
        3,
    );
    assert_eq!(
        parsed,
        vec![
            "Pull the latest changes.".to_string(),
            String::new(),
            "Run the tests.".to_string(),
        ]
    );
    assert!(
        parse_numbered_descriptions("no numbers here", 2)
            .iter()
            .all(String::is_empty)
    );
}

#[test]
fn parse_default_lists_blocks() {
    assert_eq!(
        parse_options(&[]).unwrap(),
        BlocksOptions {
            mode: BlocksMode::List {
                limit: 20,
                failed: false,
                watched: false,
                json: false,
                scope: BlockScope::Session,
            }
        }
    );
}

#[test]
fn watched_requires_session_scope_in_either_order() {
    for input in [
        "list --watched --scope persistent",
        "list --scope persistent --watched --json",
        "--scope persistent --failed --limit 1 --watched",
    ] {
        let args = input
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let error = parse_options(&args).unwrap_err();
        assert!(
            error.contains("--watched") && error.contains("session"),
            "{error}"
        );
    }
    for input in [
        "list --watched --scope session",
        "list --scope persistent --failed --json",
    ] {
        let args = input
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        parse_options(&args).unwrap();
    }
}

#[test]
fn parse_list_filters() {
    let args = vec![
        "list".to_string(),
        "--limit".to_string(),
        "5".to_string(),
        "--failed".to_string(),
        "--watched".to_string(),
    ];
    assert_eq!(
        parse_options(&args).unwrap(),
        BlocksOptions {
            mode: BlocksMode::List {
                limit: 5,
                failed: true,
                watched: true,
                json: false,
                scope: BlockScope::Session,
            }
        }
    );
}

#[test]
fn parse_show_stdout() {
    let args = vec!["show".to_string(), "2".to_string(), "--stdout".to_string()];
    assert_eq!(
        parse_options(&args).unwrap(),
        BlocksOptions {
            mode: BlocksMode::Show {
                index: Selector::Position(2),
                output: OutputSelection::Stdout
            }
        }
    );
}

#[test]
fn parse_fix_supports_json_and_ai_flags() {
    assert_eq!(
        parse_options(&[
            "fix".to_string(),
            "2".to_string(),
            "--json".to_string(),
            "--ai".to_string(),
        ])
        .unwrap(),
        BlocksOptions {
            mode: BlocksMode::Fix {
                index: Selector::Position(2),
                json: true,
                ai: true,
            }
        }
    );
}

#[test]
fn fix_json_uses_deterministic_engine_without_running_command() {
    let mut failed = block("gti status", 127, false);
    failed.stderr = "dogesh: command not found: gti".to_string();
    let mut proxy = blocks_proxy(vec![failed]);
    let (status, snapshot) = run_with_observer(
        vec![
            "blocks".to_string(),
            "fix".to_string(),
            "1".to_string(),
            "--json".to_string(),
        ],
        &mut proxy,
    );
    assert_eq!(status, ExitStatus::ExitedWith(0));
    let value: serde_json::Value = serde_json::from_str(snapshot.stdout.trim()).unwrap();
    assert_eq!(value["fixes"][0]["replacement"], "git status");
    assert!(proxy.requested_eval.is_empty());
}

#[test]
fn command_prints_block_command() {
    let ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let mut proxy = blocks_proxy(vec![block("echo hi", 0, false)]);

    let status = command(
        &ctx,
        vec!["blocks".to_string(), "command".to_string(), "1".to_string()],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
}

#[test]
fn show_stdout_outputs_block_stdout() {
    let mut proxy = blocks_proxy(vec![block_with_streams(
        "echo hi",
        "stdout text",
        "stderr text",
    )]);

    let (status, snapshot) = run_with_observer(
        vec![
            "blocks".to_string(),
            "show".to_string(),
            "1".to_string(),
            "--stdout".to_string(),
        ],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert_eq!(snapshot.stdout, "stdout text\n");
    assert_eq!(snapshot.stderr, "");
}

#[test]
fn show_stderr_outputs_block_stderr_to_stdout() {
    let mut proxy = blocks_proxy(vec![block_with_streams(
        "echo hi",
        "stdout text",
        "stderr text",
    )]);

    let (status, snapshot) = run_with_observer(
        vec![
            "blocks".to_string(),
            "show".to_string(),
            "1".to_string(),
            "--stderr".to_string(),
        ],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert_eq!(snapshot.stdout, "stderr text\n");
    assert_eq!(snapshot.stderr, "");
}

#[test]
fn show_all_outputs_metadata_and_both_streams() {
    let mut proxy = blocks_proxy(vec![block_with_streams(
        "echo hi",
        "stdout text",
        "stderr text",
    )]);

    let (status, snapshot) = run_with_observer(
        vec![
            "blocks".to_string(),
            "show".to_string(),
            "1".to_string(),
            "--all".to_string(),
        ],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(snapshot.stdout.contains("Command: echo hi"));
    assert!(snapshot.stdout.contains("--- STDOUT ---"));
    assert!(snapshot.stdout.contains("stdout text"));
    assert!(snapshot.stdout.contains("--- STDERR ---"));
    assert!(snapshot.stdout.contains("stderr text"));
    assert_eq!(snapshot.stderr, "");
}

#[test]
fn clear_removes_blocks() {
    let ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let mut proxy = blocks_proxy(vec![block("echo hi", 0, false)]);

    let status = command(
        &ctx,
        vec!["blocks".to_string(), "clear".to_string()],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(proxy.command_blocks.is_empty());
}

#[test]
fn rerun_requests_normal_shell_eval() {
    let ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let mut proxy = blocks_proxy(vec![block("echo hi", 0, false)]);

    let status = command(
        &ctx,
        vec!["blocks".to_string(), "rerun".to_string(), "1".to_string()],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert_eq!(proxy.requested_eval, vec!["echo hi".to_string()]);
}

#[test]
fn rerun_reports_rejected_nested_eval_request() {
    let ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let mut proxy = blocks_proxy(vec![block("blocks rerun 1", 0, false)]);
    proxy.request_eval_error = Some("nested command block rerun is not allowed".to_string());

    let status = command(
        &ctx,
        vec!["blocks".to_string(), "rerun".to_string(), "1".to_string()],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(1));
    assert!(proxy.requested_eval.is_empty());
}

#[tokio::test]
async fn explain_uses_ai() {
    let ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let mut proxy = blocks_proxy(vec![block("echo hi", 0, true)]);

    let status = command_async(
        &ctx,
        vec!["blocks".to_string(), "explain".to_string(), "1".to_string()],
        &mut proxy,
    )
    .await;

    assert_eq!(status, ExitStatus::ExitedWith(0));
}

#[tokio::test]
async fn diff_uses_display_order_without_eval_or_mutation() {
    let mut old = block_with_streams(
        "old\n\x1b[31mcmd\x07",
        "same\n",
        "共通\n\x1b[31m古い\x1b[0m\n",
    );
    old.id = 90;
    old.exit_code = 1;
    old.duration_ms = 81;
    let mut proxy = blocks_proxy(vec![block_with_streams("new", "same", "共通\n新しい"), old]);
    let argv = args(&["blocks", "diff", "2", "1"]);
    let (status, result) = run_with_observer(argv.clone(), &mut proxy);
    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(result.stdout.contains("A [2] old cmd (exit 1, 81 ms)"));
    assert!(result.stdout.contains("B [1] new (exit 0, 42 ms)"));
    assert!(
        result
            .stdout
            .contains("stdout\nNo display-line changes\nstderr\n- 古い\n+ 新しい")
    );
    assert!(!result.stdout.contains(['\x1b', '\x07']));
    let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    ctx.interactive = false;
    let observer = ObservedOutput::shared(4096);
    ctx.output_observer = Some(observer.clone());
    assert_eq!(command_async(&ctx, argv, &mut proxy).await, status);
    assert_eq!(observer.lock().unwrap().snapshot().stdout, result.stdout);
    assert!(proxy.requested_eval.is_empty());
    assert_eq!(proxy.command_blocks.len(), 2);
    assert_eq!(
        proxy
            .full_block_reads
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(proxy.command_blocks[1].id, 90);
    assert!(proxy.command_blocks[1].stderr.contains('\x1b'));
}

#[test]
fn diff_rejects_invalid_indices_and_options() {
    for input in [
        "diff",
        "diff 1",
        "diff 0 2",
        "diff 1 x",
        "diff 1 2 3",
        "diff 1 2 --all --stderr",
        "diff 1 2 --stdout --stderr",
        "diff 1 2 --bad",
        "diff --previous 1 2",
        "diff --previous --previous",
        "diff --previous 0",
        "diff --previous --all --all",
        "diff --previous --stdout --stderr",
    ] {
        assert!(
            parse_options(&args(&input.split_whitespace().collect::<Vec<_>>())).is_err(),
            "{input}"
        );
    }
    let (status, result) = run_with_observer(
        args(&["blocks", "diff", "1", "2"]),
        &mut blocks_proxy(vec![block("one", 0, false)]),
    );
    assert_eq!(status, ExitStatus::ExitedWith(1));
    assert!(result.stderr.contains("2 out of range"));
}

#[test]
fn diff_streams_report_missing_and_truncated_data() {
    let mut proxy = blocks_proxy(vec![
        block_with_streams("new", "... (truncated)\nx", ""),
        block_with_streams("old", "... (truncated)\nx", "error"),
    ]);
    for (flag, expected, excluded) in [
        ("--stdout", "partial", "stderr"),
        ("--stderr", "empty or not captured", "stdout\n-"),
    ] {
        let (status, result) =
            run_with_observer(args(&["blocks", "diff", "2", "1", flag]), &mut proxy);
        assert_eq!(status, ExitStatus::ExitedWith(0));
        assert!(result.stdout.contains(expected));
        assert!(!result.stdout.contains(excluded));
        assert!(!result.stdout.contains("No display-line changes"));
        if flag == "--stderr" {
            assert!(result.stdout.contains("- error"));
            assert!(result.stdout.contains("PTY"));
        }
    }
}

#[tokio::test]
async fn diff_previous_uses_nearest_exact_match_in_both_entries() {
    let make = |cwd: &str, out: &str| {
        let mut b = block_with_streams("cargo test", out, "");
        b.cwd = Some(cwd.into());
        b
    };
    let mut failed = make("/a", "... (truncated)\nold");
    failed.exit_code = 1;
    let mut proxy = blocks_proxy(vec![
        make("/a", "new"),
        make("/b", "other"),
        failed,
        make("/a", "earliest"),
    ]);
    let argv = args(&["blocks", "diff", "--previous"]);
    let (status, result) = run_with_observer(argv.clone(), &mut proxy);
    assert_eq!(status, ExitStatus::ExitedWith(0));
    for expected in [
        "A [3] cargo test (exit 1",
        "B [1]",
        "- old",
        "+ new",
        "captured output truncated",
        "empty or not captured",
    ] {
        assert!(result.stdout.contains(expected), "{}", result.stdout);
    }
    assert!(!result.stdout.contains("No display-line changes"));
    let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), true);
    let observer = ObservedOutput::shared(4096);
    ctx.output_observer = Some(observer.clone());
    assert_eq!(command_async(&ctx, argv, &mut proxy).await, status);
    assert_eq!(observer.lock().unwrap().snapshot().stdout, result.stdout);
    let (status, result) = run_with_observer(
        args(&["blocks", "diff", "--previous", "3", "--stdout"]),
        &mut proxy,
    );
    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(result.stdout.contains("A [4]"));
    assert!(result.stdout.contains("B [3]"));
    assert!(!result.stdout.contains("stderr"));
    assert!(proxy.requested_eval.is_empty());
    assert_eq!(
        proxy
            .full_block_reads
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

#[test]
fn diff_previous_errors() {
    let mut proxy = blocks_proxy(vec![block("cmd", 0, false), block("cmd", 0, false)]);
    for (index, message) in [("1", "cwd"), ("3", "out of range")] {
        let (status, result) =
            run_with_observer(args(&["blocks", "diff", "--previous", index]), &mut proxy);
        assert_eq!(status, ExitStatus::ExitedWith(1));
        assert!(result.stderr.contains(message));
    }
    proxy.command_blocks[0].cwd = Some("/a".into());
    let (status, result) = run_with_observer(args(&["blocks", "diff", "--previous"]), &mut proxy);
    assert_eq!(status, ExitStatus::ExitedWith(1));
    assert!(result.stderr.contains("no previous"));
}

#[test]
fn session_id_survives_list_and_never_falls_back_to_position() {
    let mut target = block("gti status", 127, false);
    target.id = 2;
    target.stderr = "command not found: gti".into();
    let mut proxy = blocks_proxy(vec![target]);
    let run = |args: &str, proxy: &mut TestShellProxy| {
        run_with_observer(args.split_whitespace().map(String::from).collect(), proxy)
    };
    assert!(run("blocks list", &mut proxy).1.stdout.contains("@2"));
    for id in [3, 4] {
        let mut list = block("blocks list", 0, false);
        list.id = id;
        proxy.command_blocks.insert(0, list);
    }
    assert!(
        run("blocks show @2", &mut proxy)
            .1
            .stdout
            .contains("gti status")
    );
    assert!(
        run("blocks show 2", &mut proxy)
            .1
            .stdout
            .contains("blocks list")
    );
    assert!(
        run("blocks fix @2", &mut proxy)
            .1
            .stdout
            .contains("git status")
    );
    proxy.command_blocks.pop();
    for line in ["blocks show @2", "blocks fix @2"] {
        assert_eq!(run(line, &mut proxy).0, ExitStatus::ExitedWith(1));
    }
}

#[test]
fn fix_by_id_uses_both_rust_streams_and_warns_about_cwd() {
    let mut failed = block("cargo test -p example --lib", 101, false);
    failed.id = 42;
    failed.cwd = Some("/other".into());
    failed.stdout="running 1 test\ntest m::case ... FAILED\nfailures:\nfailures:\n    m::case\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s".into();
    failed.stderr =
        "Running unittests src/lib.rs\nerror: test failed, to rerun pass `-p example --lib`".into();
    let mut proxy = blocks_proxy(vec![failed]);
    let (_, snapshot) = run_with_observer(
        "blocks fix @42 --json"
            .split_whitespace()
            .map(String::from)
            .collect(),
        &mut proxy,
    );
    let v: serde_json::Value = serde_json::from_str(snapshot.stdout.trim()).unwrap();
    assert_eq!(
        v["fixes"][0]["replacement"],
        "cargo test -p example --lib 'm::case' -- --exact"
    );
    assert!(v["fixes"][0]["title"].as_str().unwrap().contains("/other"));
    assert!(proxy.requested_eval.is_empty());
}

#[test]
fn diff_last_success_uses_exact_older_match_and_stable_ids() {
    let make = |id, cwd: &str, cmd: &str, exit| {
        let mut b = block(cmd, exit, false);
        b.id = id;
        b.cwd = Some(cwd.into());
        b.stdout = format!("{}run {id}", "共通\n".repeat(400));
        b
    };
    let mut proxy = blocks_proxy(vec![
        make(40, "/a", "test", 0),
        make(39, "/a", "test", 1),
        make(38, "/a", "test", 1),
        make(37, "/b", "test", 0),
        make(36, "/a", "test ", 0),
        make(35, "/a", "test", 0),
        make(34, "/a", "test", 0),
    ]);
    for options in ["--last-success @39", "--last-success 2", "@35 @39", "6 @39"] {
        let cmd = format!("blocks diff {options} --tail --stdout");
        let (status, out) = run_with_observer(
            args(&cmd.split_whitespace().collect::<Vec<_>>()),
            &mut proxy,
        );
        assert_eq!(status, ExitStatus::ExitedWith(0), "{}", out.stderr);
        for expected in [
            "A [6]", "B [2]", "@35", "@39", "partial", "- run 35", "+ run 39",
        ] {
            assert!(out.stdout.contains(expected), "{expected}: {}", out.stdout);
        }
    }
    let (status, out) = run_with_observer(
        args(&["blocks", "diff", "--last-success", "--stdout"]),
        &mut proxy,
    );
    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert!(out.stdout.contains("A [6]") && out.stdout.contains("B [1]"));
    assert!(!out.stdout.contains("run 40"));
    for invalid in [
        "--last-success @34",
        "@1 1",
        "--last-success --previous",
        "--last-success 1 2",
        "--tail --tail 2 1",
        "--last-success @0",
    ] {
        let cmd = format!("blocks diff {invalid}");
        let (status, out) = run_with_observer(
            args(&cmd.split_whitespace().collect::<Vec<_>>()),
            &mut proxy,
        );
        assert_eq!(status, ExitStatus::ExitedWith(1), "{invalid}");
        assert!(!out.stderr.is_empty());
    }
    assert_eq!(
        proxy
            .full_block_reads
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert!(proxy.requested_eval.is_empty());
}
