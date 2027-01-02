//! Tests for `pm` subcommands: dotenv/envrc parsing, activation safety gates, mise provider detection, and the JSON status shape.
use super::*;
use crate::test_support::{ProcessEnvGuard, TestShellProxy as TestProxy};
use dsh_types::observed_output::ObservedOutput;
use std::collections::HashMap;
use std::io::Write;
use std::os::fd::IntoRawFd;
use std::os::unix::fs::PermissionsExt;

fn observed_context() -> (Context, dsh_types::observed_output::SharedOutputObserver) {
    let mut ctx = Context::new_safe(nix::unistd::getpid(), nix::unistd::getpid(), false);
    let observer = ObservedOutput::shared(8192);
    ctx.output_observer = Some(observer.clone());
    ctx.outfile = std::fs::File::create("/dev/null").unwrap().into_raw_fd();
    ctx.errfile = std::fs::File::create("/dev/null").unwrap().into_raw_fd();
    (ctx, observer)
}

fn observed_stdout(observer: &dsh_types::observed_output::SharedOutputObserver) -> String {
    observer.lock().unwrap().snapshot().stdout
}

#[test]
fn dotenv_parser_accepts_export_and_quotes() {
    assert_eq!(
        parse_assignment_line("export FOO=\"bar baz\""),
        Some(("FOO".to_string(), "bar baz".to_string()))
    );
    assert_eq!(
        parse_assignment_line("BAD-NAME=value"),
        None,
        "invalid shell env names should be skipped"
    );
}

#[test]
fn envrc_parser_only_collects_safe_forms() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    writeln!(file, "export FOO=bar").unwrap();
    writeln!(file, "path_add ./bin").unwrap();
    writeln!(file, "source ./danger.sh").unwrap();

    let activation = parse_envrc_file(file.path()).unwrap();
    assert_eq!(
        activation,
        EnvrcActivation {
            vars: vec![("FOO".to_string(), "bar".to_string())],
            path_adds: vec!["./bin".to_string()],
        }
    );
}

#[test]
fn invalid_project_arguments_are_rejected_before_mutation() {
    let _lock = crate::chatgpt::tool::execute::tests::env_lock();
    let dir = tempfile::tempdir().unwrap();
    let _home = ProcessEnvGuard::set("HOME", dir.path().to_str().unwrap());
    let registry = get_config_path().unwrap();
    assert!(registry.starts_with(dir.path()));
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    let mut demo = Project::new("demo".into(), dir.path().to_owned());
    demo.last_accessed = 1;
    let before = serde_json::to_vec(&[demo]).unwrap();
    fs::write(&registry, &before).unwrap();
    let mut proxy = TestProxy::default();
    for line in [
        "pm rm demo --typo",
        "pm remove demo extra",
        "pm add . new extra",
        "pm work demo extra",
        "pm jump demo extra",
        "pj demo extra",
        "pm work",
        "pm rm",
    ] {
        let (ctx, output) = observed_context();
        let argv = line.split_whitespace().map(str::to_owned).collect();
        assert_eq!(
            command(&ctx, argv, &mut proxy),
            ExitStatus::ExitedWith(1),
            "{line}"
        );
        assert!(
            output.lock().unwrap().snapshot().stderr.contains("Usage:"),
            "{line}"
        );
        assert_eq!(fs::read(&registry).unwrap(), before, "{line}");
        assert!(proxy.changed_to.is_none());
    }
}

#[test]
fn project_name_from_path_falls_back_to_project() {
    assert_eq!(project_name_from_path(Path::new("/tmp/demo")), "demo");
    assert_eq!(project_name_from_path(Path::new("/")), "project");
}

#[test]
fn activation_safety_detects_sensitive_env_and_outside_path() {
    assert!(env_assignment_requires_confirmation("API_KEY", "abc123"));
    assert!(env_assignment_requires_confirmation(
        "LD_PRELOAD",
        "/tmp/hook.so"
    ));
    assert!(!env_assignment_requires_confirmation("APP_MODE", "dev"));
    assert!(activation_path_outside_root(
        Path::new("/tmp/project"),
        "../bin"
    ));
    assert!(!activation_path_outside_root(
        Path::new("/tmp/project"),
        "./bin"
    ));
}

#[test]
fn task_source_counts_groups_by_source() {
    let tasks = vec![
        task::TaskInfo::new("cargo", "test", "cargo test", "/tmp"),
        task::TaskInfo::new("cargo", "check", "cargo check", "/tmp"),
        task::TaskInfo::new("npm", "build", "npm run build", "/tmp"),
    ];

    let counts = task_source_counts(&tasks);
    assert_eq!(counts.get("cargo"), Some(&2));
    assert_eq!(counts.get("npm"), Some(&1));
}

#[test]
fn help_text_mentions_onboarding_commands() {
    let help = help_text();
    assert!(help.contains("pm init"));
    assert!(help.contains("status"));
    assert!(help.contains("activate"));
    assert!(help.contains("--dry-run"));
}

#[test]
fn activate_dry_run_masks_values_and_does_not_mutate_environment() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{\"name\":\"demo\"}").unwrap();
    std::fs::write(dir.path().join(".env"), "API_KEY=secret\nAPP_MODE=dev\n").unwrap();
    std::fs::write(
        dir.path().join(".envrc"),
        "export SERVICE_TOKEN=token\npath_add ../bin\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join(".venv/bin")).unwrap();

    let mut proxy = TestProxy {
        current_dir: dir.path().to_path_buf(),
        direnv_allowed: true,
        ..TestProxy::default()
    };
    let (ctx, observer) = observed_context();

    let status = command(
        &ctx,
        vec![
            "pm".to_string(),
            "activate".to_string(),
            "--dry-run".to_string(),
        ],
        &mut proxy,
    );

    assert_eq!(status, ExitStatus::ExitedWith(0));
    assert_eq!(proxy.set_env_calls, 0);
    assert_eq!(proxy.insert_path_calls, 0);

    let output = observed_stdout(&observer);
    assert!(output.contains(".env set API_KEY=*** confirm"));
    assert!(output.contains(".env set APP_MODE=dev"));
    assert!(output.contains(".envrc set SERVICE_TOKEN=*** confirm"));
    assert!(output.contains("confirm-outside-root"));
    assert!(output.contains("venv path_add"));
    assert!(output.contains("activation safety env_vars=3 confirm_vars=2"));
    assert!(!output.contains("secret"));
    assert!(!output.contains("SERVICE_TOKEN=token"));
}

#[test]
fn mise_activation_checks_trust_disables_hooks_and_dry_run_does_not_mutate() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mise.toml"), "[tools]\nnode = '22'\n").unwrap();
    let log = dir.path().join("mise-args.log");
    let executable = fake_mise(dir.path());

    let mut child_env = HashMap::new();
    child_env.insert("DOGESH_SHELL_ONLY".to_string(), "from-shell".to_string());
    child_env.insert(
        "DOGESH_TEST_MISE_LOG".to_string(),
        log.display().to_string(),
    );
    child_env.insert(
        "DOGESH_TEST_MISE_MISSING".to_string(),
        r#"[{"name":"python"}]"#.to_string(),
    );
    child_env.insert(
        "DOGESH_TEST_MISE_ENV".to_string(),
        r#"{"PATH":"/tmp/mise/bin","API_KEY":"secret"}"#.to_string(),
    );
    let runtime = ProjectProviderRuntime::new(Vec::new(), child_env);
    let status = MiseStatus::detect_with_executable(dir.path(), Some(executable), &runtime);
    assert_eq!(status.trust, "trusted", "{status:?}");
    assert_eq!(status.missing_tools, vec!["python"]);

    let mut proxy = TestProxy {
        current_dir: dir.path().to_path_buf(),
        direnv_allowed: false,
        ..TestProxy::default()
    };
    let (ctx, observer) = observed_context();
    activate_mise(&ctx, &mut proxy, dir.path(), &status, &runtime, true).unwrap();
    assert_eq!(proxy.set_env_calls, 0);
    let output = observed_stdout(&observer);
    assert!(output.contains("API_KEY=***"));
    assert!(!output.contains("API_KEY=secret"));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains("trust --show"));
    assert!(args.contains("--no-hooks ls --missing --json"));
    assert!(args.contains("--no-hooks env --json"));
    assert!(
        !args
            .lines()
            .any(|line| line.starts_with("trust") && line != "trust --show")
    );
    // Every mise invocation in this operation sees the same shell-only env.
    assert!(
        args.lines()
            .filter(|line| *line == "SHELL_ONLY=from-shell")
            .count()
            >= 3,
        "all mise probes should observe the shell child env, got:\n{args}"
    );
}

#[test]
fn safe_mise_config_requires_only_plain_tools_and_non_templated_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("mise.toml");
    std::fs::write(
        &config,
        "min_version = '2026.1.0'\n[tools]\nnode = ['22', '24']\n[tasks.test]\nrun = 'cargo test'\n",
    )
    .unwrap();
    assert!(mise_config_is_safe(dir.path()));

    std::fs::write(&config, "[env]\nTOKEN = 'secret'\n").unwrap();
    assert!(!mise_config_is_safe(dir.path()));

    std::fs::write(&config, "[tasks.test]\nrun = 'echo {{env.HOME}}'\n").unwrap();
    assert!(!mise_config_is_safe(dir.path()));

    std::fs::write(&config, "[tasks.test.tools]\nnode = '22'\n").unwrap();
    assert!(!mise_config_is_safe(dir.path()));
}

#[test]
fn missing_mise_tools_accepts_current_object_json_shape() {
    let mut tools = Vec::new();
    collect_missing_tool_names(
        &serde_json::json!({
            "node": [{"version": "22", "installed": false}],
            "python": []
        }),
        &mut tools,
    );
    assert_eq!(tools, vec!["node"]);
}

#[test]
fn project_status_json_reports_provider_lock_and_dev_container_shape() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{\"name\":\"demo\"}").unwrap();
    std::fs::create_dir_all(dir.path().join(".devcontainer")).unwrap();
    std::fs::write(dir.path().join(".devcontainer/devcontainer.json"), "{}").unwrap();
    let context = project_context::resolve_project_context(dir.path());
    let runtime = ProjectProviderRuntime::new(Vec::new(), HashMap::new());
    let status = build_project_status(&context, &[], &runtime);
    let value = serde_json::to_value(status).unwrap();
    assert_eq!(value["provider"], "native");
    assert_eq!(value["trust"], "not-configured");
    assert!(value.get("trust_probe_error").is_none());
    assert!(value["missing_tools"].is_array());
    assert!(
        value["dev_container"]
            .as_str()
            .unwrap()
            .ends_with(".devcontainer/devcontainer.json")
    );
}

/// A logically unset shell `PATH` stays unset: activation prepends onto the
/// shell value alone and must not resurrect a stale process `PATH`.
#[test]
fn prepend_path_does_not_resurrect_a_process_only_path() {
    let _lock = crate::chatgpt::tool::execute::tests::env_lock();
    let _guard = ProcessEnvGuard::set("PATH", "/old/process/path");
    let mut proxy = TestProxy::default();
    let root = Path::new("/proj");

    assert!(prepend_path(&mut proxy, root, "/project/bin"));
    assert_eq!(proxy.vars.get("PATH"), Some(&"/project/bin".to_string()));
}

/// A shell `PATH` is the base activation prepends onto.
#[test]
fn prepend_path_builds_on_the_shell_path() {
    let _lock = crate::chatgpt::tool::execute::tests::env_lock();
    let _guard = ProcessEnvGuard::set("PATH", "/old/process/path");
    let mut proxy = TestProxy::default();
    proxy
        .vars
        .insert("PATH".to_string(), "/shell/path".to_string());
    let root = Path::new("/proj");

    assert!(prepend_path(&mut proxy, root, "/project/bin"));
    assert_eq!(
        proxy.vars.get("PATH"),
        Some(&"/project/bin:/shell/path".to_string())
    );
}

/// Keep actual logical-PATH execution, but never exec an inode the tests write.
/// Another test's concurrent fork can inherit a fresh script's CLOEXEC writer
/// before its own exec, producing ETXTBSY even after fs::write returns here.
fn fake_mise(dir: &Path) -> PathBuf {
    let path = dir.join("mise");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/project/fixtures/mise");
    std::os::unix::fs::symlink(fixture, &path).unwrap();
    path
}

#[test]
fn mise_resolves_from_logical_shell_path() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("mise.toml"), "[tools]\n").unwrap();
    let bin_a = tempfile::tempdir().unwrap();
    let bin_b = tempfile::tempdir().unwrap();
    // Only bin-a contains an executable `mise`.
    let expected = fake_mise(bin_a.path());

    let runtime = ProjectProviderRuntime::new(
        vec![bin_a.path().to_path_buf(), bin_b.path().to_path_buf()],
        HashMap::new(),
    );
    let status = MiseStatus::detect(root.path(), &runtime);
    assert_eq!(status.trust, "trusted", "{status:?}");
    assert_eq!(status.executable.as_deref(), Some(expected.as_path()));
}

#[test]
fn mise_path_order_is_preserved() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("mise.toml"), "[tools]\n").unwrap();
    let bin_a = tempfile::tempdir().unwrap();
    let bin_b = tempfile::tempdir().unwrap();
    let exe_a = fake_mise(bin_a.path());
    let exe_b = fake_mise(bin_b.path());

    let forward = ProjectProviderRuntime::new(
        vec![bin_a.path().to_path_buf(), bin_b.path().to_path_buf()],
        HashMap::new(),
    );
    assert_eq!(
        MiseStatus::detect(root.path(), &forward)
            .executable
            .as_deref(),
        Some(exe_a.as_path())
    );

    let reverse = ProjectProviderRuntime::new(
        vec![bin_b.path().to_path_buf(), bin_a.path().to_path_buf()],
        HashMap::new(),
    );
    assert_eq!(
        MiseStatus::detect(root.path(), &reverse)
            .executable
            .as_deref(),
        Some(exe_b.as_path())
    );
}

#[test]
fn mise_skips_non_executable_candidate() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("mise.toml"), "[tools]\n").unwrap();
    let bin_a = tempfile::tempdir().unwrap();
    let bin_b = tempfile::tempdir().unwrap();
    let plain = bin_a.path().join("mise");
    std::fs::write(&plain, "not executable").unwrap();
    let mut permissions = std::fs::metadata(&plain).unwrap().permissions();
    permissions.set_mode(0o644);
    std::fs::set_permissions(&plain, permissions).unwrap();
    let expected = fake_mise(bin_b.path());

    let runtime = ProjectProviderRuntime::new(
        vec![bin_a.path().to_path_buf(), bin_b.path().to_path_buf()],
        HashMap::new(),
    );
    let status = MiseStatus::detect(root.path(), &runtime);
    assert_eq!(status.trust, "trusted", "{status:?}");
    assert_eq!(status.executable.as_deref(), Some(expected.as_path()));
}

#[test]
fn mise_subprocess_does_not_inherit_process_env() {
    // Use the fixed system shell instead of a freshly written fake executable.
    // This test owns the subprocess environment boundary, not mise CLI behavior.
    // Dedicated mise tests cover argument/probe behavior separately.
    let _lock = crate::chatgpt::tool::execute::tests::env_lock();
    let _guard = ProcessEnvGuard::set("DOGESH_PROCESS_ONLY", "must-not-leak");
    let dir = tempfile::tempdir().unwrap();

    let mut child_env = HashMap::new();
    child_env.insert("DOGESH_SHELL_ONLY".to_string(), "from-shell".to_string());
    let runtime = ProjectProviderRuntime::new(Vec::new(), child_env);
    let output = mise_output(
        Path::new("/bin/sh"),
        dir.path(),
        &[
            "-c",
            r#"
printf 'SHELL_ONLY=%s\n' "${DOGESH_SHELL_ONLY-unset}"
printf 'PROCESS_ONLY=%s\n' "${DOGESH_PROCESS_ONLY-unset}"
"#,
        ],
        &runtime,
    )
    .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("SHELL_ONLY=from-shell"),
        "shell exported env must reach mise subprocess, got:\n{stdout}"
    );
    assert!(
        stdout.contains("PROCESS_ONLY=unset"),
        "process-only env must not leak into mise subprocess, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("must-not-leak"),
        "process-global env leaked into mise subprocess:\n{stdout}"
    );
}

#[test]
fn project_status_uses_logical_path_mise() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mise.toml"), "[tools]\nnode = '22'\n").unwrap();
    std::fs::write(dir.path().join("mise.lock"), "{}").unwrap();
    let bin = tempfile::tempdir().unwrap();
    let log = dir.path().join("status-mise.log");
    fake_mise(bin.path());
    let child_env = HashMap::from([(
        "DOGESH_TEST_MISE_LOG".to_string(),
        log.display().to_string(),
    )]);
    let runtime = ProjectProviderRuntime::new(vec![bin.path().to_path_buf()], child_env);
    let context = project_context::resolve_project_context(dir.path());
    let status = build_project_status(&context, &[], &runtime);
    let value = serde_json::to_value(status).unwrap();
    assert_eq!(value["provider"], "mise");
    assert_eq!(value["trust"], "trusted");
    assert!(value.get("trust_probe_error").is_none());
    // The logical-PATH mise was actually probed.
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(logged.contains("trust --show"));
}

#[test]
fn resolve_program_without_fallback_returns_none() {
    let runtime = ProjectProviderRuntime::new(Vec::new(), HashMap::new());
    assert_eq!(runtime.resolve_program("mise"), None);
}

/// Preserve launch errors separately from the conservative safe-config fallback.
#[test]
fn mise_trust_probe_keeps_launch_error_for_safe_and_unsafe_configs() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("missing-mise");
    let runtime = ProjectProviderRuntime::new(Vec::new(), HashMap::new());
    for (config, trust) in [
        ("[tools]\n", "safe"),
        ("[env]\nAPP = 'value'\n", "untrusted"),
    ] {
        std::fs::write(dir.path().join("mise.toml"), config).unwrap();
        let status =
            MiseStatus::detect_with_executable(dir.path(), Some(executable.clone()), &runtime);
        assert_eq!(status.trust, trust);
        let error = status
            .trust_probe_error
            .as_deref()
            .expect("the underlying launch error must survive fallback");
        assert!(error.contains("failed to spawn mise provider"), "{error}");
        assert!(
            error.contains(&std::io::Error::from_raw_os_error(nix::libc::ENOENT).to_string()),
            "{error}"
        );
    }
}

#[test]
fn project_status_keeps_failed_trust_probe_exit_code_without_provider_output() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mise.toml"), "[tools]\n").unwrap();
    let bin = tempfile::tempdir().unwrap();
    fake_mise(bin.path());
    let runtime = ProjectProviderRuntime::new(
        vec![bin.path().to_path_buf()],
        HashMap::from([
            (
                "DOGESH_TEST_MISE_TRUST".to_string(),
                "PRIVATE_PROVIDER_OUTPUT".to_string(),
            ),
            ("DOGESH_TEST_MISE_TRUST_EXIT".to_string(), "17".to_string()),
        ]),
    );
    let context = project_context::resolve_project_context(dir.path());
    let value = serde_json::to_value(build_project_status(&context, &[], &runtime)).unwrap();
    assert_eq!(value["trust"], "safe");
    let error = value["trust_probe_error"].as_str().unwrap();
    assert!(error.contains("17"), "{error}");
    assert!(!value.to_string().contains("PRIVATE_PROVIDER_OUTPUT"));
}
