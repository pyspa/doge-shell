use super::detect::parse_make_target_names;
use super::*;
use crate::test_support::TestShellProxy;
use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use tempfile::tempdir;

fn empty_runtime() -> TaskDiscoveryRuntime {
    TaskDiscoveryRuntime::new(Vec::new(), HashMap::new())
}

fn runtime_with_paths(paths: Vec<std::path::PathBuf>) -> TaskDiscoveryRuntime {
    TaskDiscoveryRuntime::new(paths, HashMap::new())
}

fn write_executable_script(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn test_detect_package_json() {
    let dir = tempdir().unwrap();
    let package_json = r#"{
            "scripts": {
                "start": "node index.js",
                "test": "jest"
            }
        }"#;
    let mut file = File::create(dir.path().join("package.json")).unwrap();
    file.write_all(package_json.as_bytes()).unwrap();

    let tasks = list_tasks_in_dir(dir.path(), &empty_runtime()).unwrap();
    let start_task = tasks.iter().find(|t| t.name == "start").unwrap();
    assert_eq!(start_task.source, "npm");
    assert_eq!(start_task.command, "npm run start");

    let test_task = tasks.iter().find(|t| t.name == "test").unwrap();
    assert_eq!(test_task.source, "npm");
}

#[test]
fn package_script_names_remain_one_argument() {
    for (marker, manager) in [
        ("package-lock.json", "npm"),
        ("yarn.lock", "yarn"),
        ("pnpm-lock.yaml", "pnpm"),
        ("bun.lockb", "bun"),
    ] {
        let dir = tempdir().unwrap();
        File::create(dir.path().join(marker)).unwrap();
        fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"build all":"true","team's build":"true","lint:fix":"true"}}"#,
        )
        .unwrap();
        let tasks =
            list_tasks_in_dir_for_sources(dir.path(), &[manager], &empty_runtime()).unwrap();
        for (name, quoted) in [
            ("build all", "'build all'"),
            ("team's build", r"'team'\''s build'"),
            ("lint:fix", "lint:fix"),
        ] {
            let task = tasks.iter().find(|t| t.name == name).unwrap();
            assert_eq!(task.id, format!("{manager}:{name}"));
            assert_eq!(task.command, format!("{manager} run {quoted}"));
        }
    }
}

#[test]
fn deno_tasks_preserve_comment_markers_in_strings() {
    for (file, config) in [
        (
            "deno.json",
            r#"{"tasks":{"docs":"echo https://example.com /* literal */"}}"#,
        ),
        (
            "deno.jsonc",
            r#"{
                // A real comment
                "tasks": {
                    "docs": "echo \"quoted\" https://example.com /* literal */",
                    /* another comment */
                },
            }"#,
        ),
    ] {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join(file), config).unwrap();
        let tasks = list_tasks_in_dir_for_sources(dir.path(), &["deno"], &empty_runtime()).unwrap();
        assert!(
            tasks.iter().any(|task| task.id == "deno:docs"),
            "{file}: docs was not discovered"
        );
    }
}

#[test]
fn deno_tasks_reject_malformed_jsonc() {
    for config in [
        r#"{"tasks":{"bad":"echo x",,}}"#,
        r#"{"tasks":{"bad":"echo x"}/*comment"#,
        r#"{"tasks":{"bad":tr/* comment */ue}}"#,
    ] {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("deno.jsonc"), config).unwrap();
        let tasks = list_tasks_in_dir_for_sources(dir.path(), &["deno"], &empty_runtime()).unwrap();
        assert!(tasks.is_empty(), "accepted invalid JSONC: {config}");
    }
}

#[test]
fn test_detect_cargo_toml() {
    let dir = tempdir().unwrap();
    File::create(dir.path().join("Cargo.toml")).unwrap();

    let tasks = list_tasks_in_dir(dir.path(), &empty_runtime()).unwrap();
    assert!(
        tasks
            .iter()
            .any(|t| t.name == "build" && t.source == "cargo")
    );
    assert!(
        tasks
            .iter()
            .any(|t| t.name == "check" && t.source == "cargo")
    );
}

#[test]
fn parse_gradle_tasks_reads_task_names_from_gradle_output() {
    let output = r#"
Build tasks
-----------
assemble - Assembles the outputs of this project.
build - Assembles and tests this project.
:app:testDebugUnitTest - Run unit tests.
help
"#;

    assert_eq!(
        parse_gradle_task_names(output),
        vec![
            "assemble".to_string(),
            "build".to_string(),
            ":app:testDebugUnitTest".to_string(),
        ]
    );
}

#[test]
fn metadata_summary_does_not_execute_gradle() {
    let dir = tempdir().unwrap();
    File::create(dir.path().join("build.gradle")).unwrap();

    let summary = summarize_tasks_in_dir_metadata_only(dir.path()).unwrap();
    assert!(summary.tasks.is_empty());
    assert_eq!(summary.deferred_sources, vec!["gradle".to_string()]);
}

#[test]
fn test_detect_yarn() {
    let dir = tempdir().unwrap();
    let package_json = r#"{ "scripts": { "build": "echo build" } }"#;
    File::create(dir.path().join("package.json"))
        .unwrap()
        .write_all(package_json.as_bytes())
        .unwrap();
    File::create(dir.path().join("yarn.lock")).unwrap();

    let tasks = list_tasks_in_dir(dir.path(), &empty_runtime()).unwrap();
    let task = tasks.first().unwrap();
    assert_eq!(task.source, "yarn");
    assert_eq!(task.command, "yarn run build");
}

#[test]
fn test_detect_tasks_from_project_root_when_called_from_subdir() {
    let dir = tempdir().unwrap();
    let package_json = r#"{ "scripts": { "build": "echo build" } }"#;
    File::create(dir.path().join("package.json"))
        .unwrap()
        .write_all(package_json.as_bytes())
        .unwrap();
    File::create(dir.path().join("mise.toml"))
        .unwrap()
        .write_all(b"[tasks.dev]\nrun = 'npm run dev'\n")
        .unwrap();
    let nested = dir.path().join("src").join("nested");
    fs::create_dir_all(&nested).unwrap();

    let tasks = list_tasks_in_dir(&nested, &empty_runtime()).unwrap();
    assert!(
        tasks
            .iter()
            .any(|task| task.name == "build" && task.source == "npm")
    );
    assert!(
        tasks
            .iter()
            .any(|task| task.name == "dev" && task.source == "mise")
    );
}

#[test]
fn source_scoped_task_detection_does_not_execute_makefile_for_npm() {
    let dir = tempdir().unwrap();
    let marker = dir.path().join("should-not-exist");
    File::create(dir.path().join("package.json"))
        .unwrap()
        .write_all(br#"{ "scripts": { "build": "echo build" } }"#)
        .unwrap();
    File::create(dir.path().join("Makefile"))
        .unwrap()
        .write_all(format!("$(shell touch {})\nall:\n\t@echo all\n", marker.display()).as_bytes())
        .unwrap();

    let tasks = list_tasks_in_dir_for_sources(dir.path(), &["npm"], &empty_runtime()).unwrap();
    assert!(
        tasks
            .iter()
            .any(|task| task.source == "npm" && task.name == "build")
    );
    assert!(
        !marker.exists(),
        "npm-scoped task detection must not invoke make"
    );
}

#[test]
fn metadata_summary_does_not_execute_makefile() {
    let dir = tempdir().unwrap();
    let marker = dir.path().join("should-not-exist");
    File::create(dir.path().join("Makefile"))
        .unwrap()
        .write_all(format!("$(shell touch {})\nall:\n\t@echo all\n", marker.display()).as_bytes())
        .unwrap();

    let summary = summarize_tasks_in_dir_metadata_only(dir.path()).unwrap();
    assert!(summary.tasks.is_empty());
    assert_eq!(summary.deferred_sources, vec!["make".to_string()]);
    assert!(
        !marker.exists(),
        "metadata-only task summary must not invoke make"
    );
}

#[test]
fn parse_make_targets_reads_targets_with_and_without_prerequisites() {
    // `make -pRrq` prints prerequisite-carrying rules as one line:
    // `dev: build`. Dropping them made every such target uncompletable.
    let dump = "dev: build\nci: build\nbuild:\n\t@true\n";

    assert_eq!(
        parse_make_target_names(dump),
        vec!["dev".to_string(), "ci".to_string(), "build".to_string()]
    );
}

#[test]
fn parse_make_targets_skips_assignments_comments_builtin_colon_rules_and_makefiles() {
    // Comments, variable assignments, the built-in `:`/`::` rules, pattern
    // rules, recipes, and the makefiles themselves never name a runnable
    // target; completing them offered `:` and `Makefile` as bogus tasks.
    let dump = concat!(
        "SHELL := /bin/sh\n",
        "FLAGS ::= -O3\n",
        "# パターン指定 変数 値\n",
        "# ターゲットではありません:\n",
        "MAKECMDGOALS := :\n",
        "::\n",
        ":\n",
        "Makefile:\n",
        "makefile:\n",
        "GNUmakefile:\n",
        ".PHONY: build ci dev\n",
        "%.o: %.c\n",
        "\techo 'a: b'\n",
    );

    assert_eq!(parse_make_target_names(dump), Vec::<String>::new());
}

#[test]
fn parse_make_targets_collects_multi_target_and_double_colon_rules() {
    let dump = concat!(
        "alpha beta: deps\n",
        "all::\n",
        "distclean:: clean\n",
        "foo: BIN := /usr/bin\n",
    );

    assert_eq!(
        parse_make_target_names(dump),
        vec![
            "alpha".to_string(),
            "beta".to_string(),
            "all".to_string(),
            "distclean".to_string(),
            "foo".to_string(),
        ]
    );
}

#[test]
fn parse_make_targets_keeps_plain_recipe_targets() {
    let dump = "test-target:\n\t@true\n";

    assert_eq!(parse_make_target_names(dump), vec!["test-target"]);
}

#[test]
fn parse_make_targets_skips_variable_values_that_contain_a_colon() {
    // Variable dumps are verbatim (`PATH = /bin:/usr/bin`,
    // `DISPLAY = :w3`), and their values often carry `:`. In these lines the
    // `=` sits before the colon, which never happens in a rule line.
    let dump = concat!(
        "PATH = /home/ma2/.local/bin:/usr/bin:/bin\n",
        "DISPLAY = :w3\n",
        "DBUS_SESSION_BUS_ADDRESS = unix:path=/run/user/1000/bus\n",
        "XDG_DATA_DIRS = /home/ma2/.local/share/flatpak/exports/share:\n",
        "all:\n",
        "\t@true\n",
    );

    assert_eq!(parse_make_target_names(dump), vec!["all"]);
}

#[test]
fn parse_make_targets_skips_recipe_prefix_lines() {
    // With `.RECIPEPREFIX = >`, GNU make prints recipe lines with the
    // prefix instead of a tab; a recipe carrying `:` (a URL here) must not
    // become a target.
    let dump = concat!(
        ".RECIPEPREFIX = >\n",
        "# 変数の値 (ファイル 'Makefile', 1 行目)\n",
        "build:\n",
        "#  コマンドを実行する (ファイル 'Makefile', 3 行目)\n",
        ">curl -s https://example.com:8080\n",
    );

    assert_eq!(parse_make_target_names(dump), vec!["build"]);
}

/// Machine providers never run in metadata-only mode: with a mise marker
/// present, only the static file parser contributes. Full discovery would
/// prefer the provider's machine-readable output when `mise` resolves.
#[test]
fn metadata_summary_never_executes_machine_providers() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("mise.toml"),
        "[tasks.static_dev]\nrun = 'npm run dev'\n",
    )
    .unwrap();

    let summary = summarize_tasks_in_dir_metadata_only(dir.path()).unwrap();
    assert!(
        summary
            .tasks
            .iter()
            .any(|task| task.source == "mise" && task.name == "static_dev"),
        "static mise tasks must still surface: {:?}",
        summary.tasks
    );
    assert!(
        summary.deferred_sources.is_empty(),
        "mise needs no deferral: {:?}",
        summary.deferred_sources
    );
}

#[test]
fn parse_options_preserves_task_name_literals() {
    let args = vec![
        "--source".to_string(),
        "cargo".to_string(),
        "build".to_string(),
    ];
    let opts = parse_options(&args).unwrap();
    assert_eq!(opts.source.as_deref(), Some("cargo"));
    assert_eq!(opts.target.as_deref(), Some("build"));

    let args = vec!["npm:test".to_string()];
    let opts = parse_options(&args).unwrap();
    assert_eq!(opts.source.as_deref(), None);
    assert_eq!(opts.target.as_deref(), Some("npm:test"));
}

#[test]
fn parse_options_allows_colon_task_names_with_source_filter() {
    let args = vec![
        "--source".to_string(),
        "npm".to_string(),
        "lint:fix".to_string(),
    ];
    let opts = parse_options(&args).unwrap();
    assert_eq!(opts.source.as_deref(), Some("npm"));
    assert_eq!(opts.target.as_deref(), Some("lint:fix"));
}

#[test]
fn select_task_reports_ambiguous_names() {
    let tasks = vec![
        Task::test("cargo", "test", "cargo test"),
        Task::test("npm", "test", "npm run test"),
    ];

    match select_task(&tasks, None, "test") {
        TaskSelection::Ambiguous { matches, .. } => assert_eq!(matches.len(), 2),
        _ => panic!("expected ambiguous task selection"),
    }

    match select_task(&tasks, Some("cargo"), "test") {
        TaskSelection::Selected(task) => assert_eq!(task.command, "cargo test"),
        _ => panic!("expected source-qualified task selection"),
    }
}

#[test]
fn select_task_supports_qualified_source_without_breaking_colon_task_names() {
    let tasks = vec![
        Task::test("cargo", "build", "cargo build"),
        Task::test("npm", "lint:fix", "npm run lint:fix"),
    ];

    match select_task(&tasks, None, "cargo:build") {
        TaskSelection::Selected(task) => assert_eq!(task.command, "cargo build"),
        _ => panic!("expected known source-qualified task selection"),
    }

    match select_task(&tasks, None, "lint:fix") {
        TaskSelection::Selected(task) => assert_eq!(task.command, "npm run lint:fix"),
        _ => panic!("expected colon-containing task name to remain literal"),
    }

    match select_task(&tasks, Some("npm"), "lint:fix") {
        TaskSelection::Selected(task) => assert_eq!(task.command, "npm run lint:fix"),
        _ => panic!("expected source filter with colon-containing task name"),
    }
}

#[test]
fn filtered_tasks_supports_source_and_target_filters() {
    let tasks = vec![
        Task::test("cargo", "build", "cargo build"),
        Task::test("cargo", "test", "cargo test"),
        Task::test("npm", "test", "npm run test"),
    ];

    let filtered = filtered_tasks(&tasks, Some("cargo"), Some("test"));
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].command, "cargo test");
}

#[test]
fn filtered_tasks_for_request_supports_known_source_qualifier() {
    let tasks = vec![
        Task::test("cargo", "build", "cargo build"),
        Task::test("npm", "lint:fix", "npm run lint:fix"),
    ];

    let filtered = filtered_tasks_for_request(&tasks, None, Some("cargo:build"));
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].command, "cargo build");

    let filtered = filtered_tasks_for_request(&tasks, None, Some("lint:fix"));
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].command, "npm run lint:fix");
}

#[test]
fn empty_discovery_fails_named_runs_but_allows_listing() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    let mut proxy = TestShellProxy {
        current_dir: dir.path().to_owned(),
        ..TestShellProxy::default()
    };
    let pid = nix::unistd::getpid();
    let ctx = Context::new_safe(pid, pid, false);
    for (args, code) in [
        ("task absent", 1),
        ("task --source cargo absent", 1),
        ("task cargo:absent", 1),
        ("task", 0),
        ("task --list absent", 0),
        ("task --json", 0),
        ("task --source cargo --json absent", 0),
    ] {
        let argv = args.split_whitespace().map(str::to_string).collect();
        assert_eq!(
            command(&ctx, argv, &mut proxy),
            ExitStatus::ExitedWith(code),
            "{args}"
        );
    }
    assert!(proxy.dispatched.is_empty());
}

#[test]
fn command_dispatches_selected_task_through_shell_without_duplicate_sh() {
    let dir = tempdir().unwrap();
    File::create(dir.path().join("Cargo.toml")).unwrap();
    let mut proxy = TestShellProxy {
        current_dir: dir.path().to_path_buf(),
        allow_dispatch: true,
        ..TestShellProxy::default()
    };
    let pid = nix::unistd::getpid();
    let ctx = Context::new_safe(pid, pid, false);

    let status = command(
        &ctx,
        vec!["task".to_string(), "build".to_string()],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert_eq!(
        proxy.dispatched,
        vec![(
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                format!(
                    "cd {} && cargo build",
                    dir.path().canonicalize().unwrap().display()
                )
            ]
        )]
    );
}

#[test]
fn forwards_arguments_after_separator_with_shell_quoting() {
    let task = Task::test("npm", "test", "npm run test");
    assert_eq!(
        task_execution_command(&task, &["--".into(), "".into()]),
        "cd /tmp && npm run test -- ''"
    );
    assert_eq!(
        task_execution_command(&task, &["--watch".to_string(), "two words".to_string()]),
        "cd /tmp && npm run test -- --watch 'two words'"
    );
    let options = parse_options(&[
        "npm:test".to_string(),
        "--".to_string(),
        "--watch".to_string(),
    ])
    .unwrap();
    assert_eq!(options.target.as_deref(), Some("npm:test"));
    assert_eq!(options.forward_args, vec!["--watch"]);

    let cargo = Task::test("cargo", "test", "cargo test");
    assert_eq!(
        task_execution_command(&cargo, &["--workspace".to_string()]),
        "cd /tmp && cargo test --workspace"
    );
}

#[test]
fn parses_machine_readable_mise_tasks() {
    let value = serde_json::json!([{"name": "test"}, {"name": "lint"}]);
    let tasks = parse_mise_tasks_json(&value);
    assert_eq!(tasks[0].name, "test");
    assert_eq!(tasks[0].command, "mise run test");
}

#[test]
fn parses_machine_readable_turbo_tasks_without_package_duplicates() {
    let value = serde_json::json!({
        "tasks": [
            {"taskId": "web#build", "task": "build", "package": "web"},
            {"taskId": "docs#build", "task": "build", "package": "docs"},
            {"taskId": "web#lint", "task": "lint", "package": "web"}
        ]
    });
    let tasks = parse_turbo_tasks_json(&value);
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0].command, "turbo run build");
    assert_eq!(tasks[1].command, "turbo run lint");
}

#[test]
fn task_info_has_stable_qualified_id_and_cwd() {
    let task = TaskInfo::new("nx", "web:test", "nx run web:test", "/repo");
    assert_eq!(task.id, "nx:web:test");
    assert_eq!(task.cwd, "/repo");
}

/// A non-executable `gradlew` must neither run nor appear in display:
/// discovery falls back to global `gradle`, displayed as `gradle`.
#[test]
fn non_executable_gradlew_falls_back_to_global_gradle_display() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("build.gradle"), "").unwrap();
    // Present but without the executable bit: unusable for both.
    fs::write(dir.path().join("gradlew"), "#!/bin/sh\n").unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable_script(
        &bin.join("gradle"),
        "#!/bin/sh\nprintf 'assemble - Assembles.\\n'\n",
    );

    let runtime = runtime_with_paths(vec![bin]);
    let tasks = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    let task = tasks
        .iter()
        .find(|task| task.source == "gradle" && task.name == "assemble")
        .expect("expected gradle assemble task");
    assert_eq!(
        task.command, "gradle assemble",
        "display must match the executed provider: {task:?}"
    );
}

/// Provider identity hashing follows the source filter: installing `just`
/// invalidates unfiltered lookups but leaves npm-scoped entries alone.
/// (The PATH itself stays identical here: any PATH change intentionally
/// alters every signature via the runtime scope.)
#[test]
fn npm_scoped_signature_ignores_unrelated_provider_changes() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("package.json"),
        r#"{ "scripts": { "build": "echo build" } }"#,
    )
    .unwrap();
    fs::write(dir.path().join("Justfile"), "build:\n\techo build\n").unwrap();
    let root = project_context::resolve_project_context(dir.path()).project_root;
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let runtime = runtime_with_paths(vec![bin.clone()]);

    let npm_before = discovery_signature(&root, Some(&["npm"]), &runtime);
    let all_before = discovery_signature(&root, None, &runtime);
    write_executable_script(&bin.join("just"), "#!/bin/sh\nprintf 'build'\n");

    assert_eq!(
        npm_before,
        discovery_signature(&root, Some(&["npm"]), &runtime),
        "unrelated provider install must not churn npm-scoped cache"
    );
    assert_ne!(
        all_before,
        discovery_signature(&root, None, &runtime),
        "unfiltered signature must still track provider identity"
    );
}

#[test]
fn provider_process_is_killed_after_timeout() {
    // Shell builtins only (`:` is a no-op): with the provider environment
    // cleared, even `sleep` resolution would depend on PATH, so the fixture
    // must not need any external binary.
    let start = std::time::Instant::now();
    let result = command_output_with_timeout(
        Path::new("/bin/sh"),
        &["-c", "while :; do :; done"],
        Path::new("/tmp"),
        Duration::from_millis(20),
        &std::collections::BTreeMap::new(),
    );
    assert!(result.unwrap_err().to_string().contains("timed out"));
    assert!(start.elapsed() < Duration::from_millis(500));
}

#[test]
fn task_cache_invalidates_when_project_marker_changes() {
    let dir = tempdir().unwrap();
    let runtime = empty_runtime();
    let package = dir.path().join("package.json");
    fs::write(&package, r#"{"scripts":{"first":"echo first"}}"#).unwrap();
    let first = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(first.iter().any(|task| task.name == "first"));

    std::thread::sleep(Duration::from_millis(10));
    fs::write(&package, r#"{"scripts":{"second":"echo second"}}"#).unwrap();
    let second = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(second.iter().any(|task| task.name == "second"));
    assert!(!second.iter().any(|task| task.name == "first"));
}

#[test]
fn task_signature_ignores_descendants_outside_nx_projects() {
    let dir = tempdir().unwrap();
    let runtime = empty_runtime();
    let project = dir.path().join("Library/CloudStorage/project.json");
    fs::create_dir_all(project.parent().unwrap()).unwrap();
    let before = discovery_signature(dir.path(), None, &runtime);
    fs::write(&project, r#"{"name":"unrelated","targets":{"test":{}}}"#).unwrap();
    assert_eq!(before, discovery_signature(dir.path(), None, &runtime));
    assert!(list_tasks_in_dir(dir.path(), &runtime).unwrap().is_empty());
}

#[test]
fn nx_cli_signature_separates_provider_epoch_from_discovery_identity() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("nx.json"), "{}\n").unwrap();
    let local_bin = dir.path().join("node_modules/.bin");
    fs::create_dir_all(&local_bin).unwrap();
    write_executable_script(&local_bin.join("nx"), "#!/bin/sh\nexit 0\n");
    let runtime = TaskDiscoveryRuntime::new(Vec::new(), HashMap::new());
    let epoch_20 = super::runtime::discovery_signature_at(
        dir.path(),
        Some(&["nx"]),
        &runtime,
        std::time::UNIX_EPOCH + Duration::from_secs(100),
    );
    let epoch_21 = super::runtime::discovery_signature_at(
        dir.path(),
        Some(&["nx"]),
        &runtime,
        std::time::UNIX_EPOCH + Duration::from_secs(105),
    );

    assert!(epoch_20.is_nx_cli_backed());
    assert_ne!(epoch_20, epoch_21, "full cache freshness includes Nx epoch");
    assert!(epoch_20.has_same_inputs_as(&epoch_21));

    let changed_runtime = TaskDiscoveryRuntime::new(
        Vec::new(),
        HashMap::from([("DOGESH_TASK_TEST".to_string(), "changed".to_string())]),
    );
    let changed_inputs = super::runtime::discovery_signature_at(
        dir.path(),
        Some(&["nx"]),
        &changed_runtime,
        std::time::UNIX_EPOCH + Duration::from_secs(105),
    );
    assert!(!epoch_20.has_same_inputs_as(&changed_inputs));

    fs::remove_file(local_bin.join("nx")).unwrap();
    let static_runtime = TaskDiscoveryRuntime::new(Vec::new(), HashMap::new());
    let static_signature = discovery_signature(dir.path(), Some(&["nx"]), &static_runtime);
    assert!(!static_signature.is_nx_cli_backed());
}

#[test]
fn task_cache_invalidates_when_descendant_nx_marker_changes() {
    let dir = tempdir().unwrap();
    let runtime = empty_runtime();
    fs::write(dir.path().join("workspace.json"), r#"{"projects":{}}"#).unwrap();
    let app = dir.path().join("apps/api");
    fs::create_dir_all(&app).unwrap();
    let project = app.join("project.json");
    fs::write(&project, r#"{"name":"api","targets":{"build":{}}}"#).unwrap();
    let first = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(first.iter().any(|task| task.name == "api:build"));

    std::thread::sleep(Duration::from_millis(10));
    fs::write(&project, r#"{"name":"api","targets":{"test":{}}}"#).unwrap();
    let second = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(second.iter().any(|task| task.name == "api:test"));
    assert!(!second.iter().any(|task| task.name == "api:build"));
}

/// Logical PATH is the executable lookup authority: only `shell-bin` is
/// searched, so the provider there resolves and the one in `other-bin`
/// does not. `std::env::PATH` is never touched.
#[test]
fn provider_lookup_uses_logical_shell_path_only() {
    let dir = tempdir().unwrap();
    let shell_bin = dir.path().join("shell-bin");
    let other_bin = dir.path().join("other-bin");
    fs::create_dir_all(&shell_bin).unwrap();
    fs::create_dir_all(&other_bin).unwrap();
    write_executable_script(
        &shell_bin.join("zz-task-provider"),
        "#!/bin/sh\nprintf 'ok\\n'\n",
    );
    write_executable_script(
        &other_bin.join("zz-other-provider"),
        "#!/bin/sh\nprintf 'ok\\n'\n",
    );

    let runtime = runtime_with_paths(vec![shell_bin]);
    assert!(
        runtime.resolve_program("zz-task-provider").is_some(),
        "provider on the logical shell PATH must resolve"
    );
    assert!(
        runtime.resolve_program("zz-other-provider").is_none(),
        "provider outside the logical shell PATH must not resolve"
    );
}

/// A plain file without the executable bit is not a provider candidate,
/// on Linux and macOS alike.
#[test]
fn provider_lookup_rejects_non_executable_files() {
    let dir = tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("zz-plain-file"), "#!/bin/sh\nprintf 'ok\\n'\n").unwrap();

    let runtime = runtime_with_paths(vec![bin]);
    assert!(
        runtime.resolve_program("zz-plain-file").is_none(),
        "non-executable file must not resolve as a provider"
    );
}

/// Changing only the shell PATH invalidates the task cache: the same
/// `mise.toml` marker yields the other provider's catalog.
#[test]
fn task_cache_invalidates_when_shell_path_changes() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("mise.toml"),
        "[tasks.static_one]\nrun = 'echo static'\n",
    )
    .unwrap();
    let bin_a = dir.path().join("bin-a");
    let bin_b = dir.path().join("bin-b");
    fs::create_dir_all(&bin_a).unwrap();
    fs::create_dir_all(&bin_b).unwrap();
    write_executable_script(
        &bin_a.join("mise"),
        "#!/bin/sh\nprintf '[{\"name\":\"from-a\"}]'\n",
    );
    write_executable_script(
        &bin_b.join("mise"),
        "#!/bin/sh\nprintf '[{\"name\":\"from-b\"}]'\n",
    );

    let runtime_a = runtime_with_paths(vec![bin_a]);
    let from_a = list_tasks_in_dir(dir.path(), &runtime_a).unwrap();
    assert!(
        from_a.iter().any(|task| task.name == "from-a"),
        "expected from-a in {from_a:?}"
    );

    // No marker change: only the runtime PATH differs.
    let runtime_b = runtime_with_paths(vec![bin_b]);
    let from_b = list_tasks_in_dir(dir.path(), &runtime_b).unwrap();
    assert!(
        from_b.iter().any(|task| task.name == "from-b"),
        "expected from-b in {from_b:?}"
    );
    assert!(
        !from_b.iter().any(|task| task.name == "from-a"),
        "stale from-a must not survive a PATH change: {from_b:?}"
    );
}

/// Changing only an exported shell variable invalidates provider-dependent
/// cache entries: the cache scope covers the child environment, not PATH.
#[test]
fn task_cache_invalidates_when_exported_env_changes() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("mise.toml"),
        "[tasks.static_one]\nrun = 'echo static'\n",
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable_script(
        &bin.join("mise"),
        "#!/bin/sh\nprintf '[{\"name\":\"env-%s\"}]' \"$DOGESH_TASK_TEST\"\n",
    );

    let runtime_a = TaskDiscoveryRuntime::new(
        vec![bin.clone()],
        HashMap::from([("DOGESH_TASK_TEST".to_string(), "A".to_string())]),
    );
    let tasks_a = list_tasks_in_dir(dir.path(), &runtime_a).unwrap();
    assert!(
        tasks_a.iter().any(|task| task.name == "env-A"),
        "expected env-A in {tasks_a:?}"
    );

    let runtime_b = TaskDiscoveryRuntime::new(
        vec![bin],
        HashMap::from([("DOGESH_TASK_TEST".to_string(), "B".to_string())]),
    );
    let tasks_b = list_tasks_in_dir(dir.path(), &runtime_b).unwrap();
    assert!(
        tasks_b.iter().any(|task| task.name == "env-B"),
        "expected env-B in {tasks_b:?}"
    );
    assert!(
        !tasks_b.iter().any(|task| task.name == "env-A"),
        "stale env-A must not survive an exported-env change: {tasks_b:?}"
    );
}

/// The provider subprocess sees the shell snapshot: the task name echoes
/// the exported value the runtime carried, proving `env_clear` + `envs`
/// delivery without touching process-global state.
#[test]
fn provider_subprocess_receives_shell_child_environment() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("mise.toml"),
        "[tasks.static_one]\nrun = 'echo static'\n",
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable_script(
        &bin.join("mise"),
        "#!/bin/sh\nprintf '[{\"name\":\"seen-%s\"}]' \"$DOGESH_TASK_TEST\"\n",
    );

    let runtime = TaskDiscoveryRuntime::new(
        vec![bin],
        HashMap::from([("DOGESH_TASK_TEST".to_string(), "expected".to_string())]),
    );
    let tasks = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(
        tasks.iter().any(|task| task.name == "seen-expected"),
        "provider must observe the shell snapshot env: {tasks:?}"
    );
}

/// Adding a package-manager lockfile flips the JS manager and must
/// invalidate the cache: `npm` becomes `yarn` with no other change.
#[test]
fn task_cache_invalidates_when_js_lockfile_marker_added() {
    let dir = tempdir().unwrap();
    let runtime = empty_runtime();
    fs::write(
        dir.path().join("package.json"),
        r#"{ "scripts": { "build": "echo build" } }"#,
    )
    .unwrap();

    let before = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(
        before
            .iter()
            .any(|task| task.source == "npm" && task.name == "build"),
        "expected npm task before lockfile: {before:?}"
    );

    fs::write(dir.path().join("yarn.lock"), "").unwrap();
    let after = list_tasks_in_dir(dir.path(), &runtime).unwrap();
    assert!(
        after
            .iter()
            .any(|task| task.source == "yarn" && task.name == "build"),
        "expected yarn task after yarn.lock: {after:?}"
    );
    assert!(
        !after.iter().any(|task| task.source == "npm"),
        "stale npm source must not survive yarn.lock: {after:?}"
    );
}

/// `.justfile` and Gradle markers participate in the canonical signature.
#[test]
fn discovery_signature_covers_justfile_and_gradle_markers() {
    let dir = tempdir().unwrap();
    let runtime = empty_runtime();
    fs::write(
        dir.path().join("package.json"),
        r#"{ "scripts": { "build": "echo build" } }"#,
    )
    .unwrap();
    let root = project_context::resolve_project_context(dir.path()).project_root;

    let before = discovery_signature(&root, None, &runtime);
    fs::write(dir.path().join(".justfile"), "build:\n\techo build\n").unwrap();
    let with_just = discovery_signature(&root, None, &runtime);
    assert_ne!(
        before, with_just,
        ".justfile must change the task discovery signature"
    );

    fs::write(dir.path().join("build.gradle"), "").unwrap();
    let with_gradle = discovery_signature(&root, None, &runtime);
    assert_ne!(
        with_just, with_gradle,
        "build.gradle must change the task discovery signature"
    );
}
