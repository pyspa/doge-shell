use super::Prompt;
use super::context::PromptContext;
use super::modules::PromptModule;
use super::modules::execution_time::ExecutionTimeModule;
use super::modules::exit_status::ExitStatusModule;
use super::modules::nodejs::NodeModule;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn test_execution_time_module_short() {
    let module = ExecutionTimeModule::new();
    let current_dir = PathBuf::from("/");
    let context = PromptContext {
        current_dir: &current_dir,
        project_root: None,
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: false,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: None,
        node_source: None,
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 0,
        last_duration: Some(Duration::from_secs(5)),
    };

    let output = module.render(&context).unwrap();
    assert!(output.contains("5s"));
}

#[test]
fn test_execution_time_module_long() {
    let module = ExecutionTimeModule::new();
    let current_dir = PathBuf::from("/");
    let context = PromptContext {
        current_dir: &current_dir,
        project_root: None,
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: false,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: None,
        node_source: None,
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 0,
        last_duration: Some(Duration::from_secs(65)),
    };

    let output = module.render(&context).unwrap();
    assert!(output.contains("1m5s"));
}

#[test]
fn test_execution_time_module_none_under_threshold() {
    let module = ExecutionTimeModule::new();
    let current_dir = PathBuf::from("/");
    let context = PromptContext {
        current_dir: &current_dir,
        project_root: None,
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: false,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: None,
        node_source: None,
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 0,
        last_duration: Some(Duration::from_secs(1)),
    };

    assert!(module.render(&context).is_none());
}

#[test]
fn test_exit_status_module_success() {
    let module = ExitStatusModule::new();
    let current_dir = PathBuf::from("/");
    let context = PromptContext {
        current_dir: &current_dir,
        project_root: None,
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: false,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: None,
        node_source: None,
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 0,
        last_duration: None,
    };

    assert!(module.render(&context).is_none());
}

#[test]
fn test_exit_status_module_failure() {
    let module = ExitStatusModule::new();
    let current_dir = PathBuf::from("/");
    let context = PromptContext {
        current_dir: &current_dir,
        project_root: None,
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: false,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: None,
        node_source: None,
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 127,
        last_duration: None,
    };

    let output = module.render(&context).unwrap();
    assert!(output.contains("✘"));
    assert!(output.contains("127"));
}

#[test]
fn test_parse_git_status_output() {
    let output = r#"# branch.oid (hash)
# branch.head master
# branch.ab +1 -1
1 .M N... 100644 100644 100644 (hash) (hash) modified_file
1 M. N... 100644 100644 100644 (hash) (hash) staged_file
? untracked_file
u UU N... 100644 100644 100644 (hash) (hash) conflicted_file
2 R. N... 100644 100644 100644 (hash) (hash) R100 renamed_file orig_file
"#;

    // Use the pub(crate) function from parent module
    use super::parse_git_status_output;

    let status = parse_git_status_output(output.as_bytes()).unwrap();

    assert_eq!(status.branch, "master");
    assert_eq!(status.ahead, 1);
    assert_eq!(status.behind, 1);
    assert_eq!(status.modified, 1); // modified_file
    assert_eq!(status.staged, 2); // staged_file + renamed_file
    assert_eq!(status.untracked, 1);
    assert_eq!(status.conflicted, 1);
    assert_eq!(status.renamed, 1);
}

#[test]
fn node_module_uses_project_root_and_runtime_source() {
    let module = NodeModule::new();
    let dir = tempdir().unwrap();
    let project_root = dir.path().join("web");
    let nested = project_root.join("src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(project_root.join("package.json"), "{\"name\":\"web\"}").unwrap();

    let context = PromptContext {
        current_dir: &nested,
        project_root: Some(&project_root),
        git_root: None,
        git_status: None,
        has_rust_project: false,
        has_node_project: true,
        has_python_project: false,
        has_go_project: false,
        rust_version: None,
        rust_source: None,
        node_version: Some("v20.11.0"),
        node_source: Some(".nvmrc"),
        python_version: None,
        python_source: None,
        go_version: None,
        go_source: None,
        k8s_context: None,
        k8s_namespace: None,
        aws_profile: None,
        docker_context: None,
        last_exit_status: 0,
        last_duration: None,
    };

    let output = module.render(&context).unwrap();
    assert!(output.contains("v20.11.0"));
    assert!(output.contains("(.nvmrc)"));
}

#[test]
fn prompt_detects_project_types_from_parent_directory() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{\"name\":\"demo\"}").unwrap();
    std::fs::write(dir.path().join(".nvmrc"), "20.11.0\n").unwrap();
    let nested = dir.path().join("src").join("nested");
    std::fs::create_dir_all(&nested).unwrap();

    let mut prompt = Prompt::new(nested.clone(), "🐕 < ".to_string());
    prompt.set_current(&nested);

    assert!(prompt.needs_node_check());
}

#[test]
fn kube_config_present_uses_existing_explicit_env() {
    let dir = tempdir().unwrap();
    let config = dir.path().join("kubeconfig");
    std::fs::write(&config, "apiVersion: v1\n").unwrap();

    assert!(super::kube_config_present_from(
        Some(config.as_os_str()),
        None
    ));
}

#[test]
fn kube_config_present_rejects_missing_explicit_env() {
    assert!(!super::kube_config_present_from(
        Some(OsStr::new("/missing/kubeconfig")),
        None
    ));
}

#[test]
fn kube_config_present_uses_any_existing_env_path() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("missing");
    let config = dir.path().join("kubeconfig");
    std::fs::write(&config, "apiVersion: v1\n").unwrap();
    let paths = std::env::join_paths([missing.as_os_str(), config.as_os_str()]).unwrap();

    assert!(super::kube_config_present_from(
        Some(paths.as_os_str()),
        None
    ));
}

#[test]
fn kube_config_present_ignores_empty_env_without_home_config() {
    assert!(!super::kube_config_present_from(
        Some(OsStr::new(" ")),
        None
    ));
}

#[test]
fn kube_config_present_falls_back_to_home_file() {
    let dir = tempdir().unwrap();
    let kube_dir = dir.path().join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    std::fs::write(kube_dir.join("config"), "apiVersion: v1\n").unwrap();

    assert!(super::kube_config_present_from(None, Some(dir.path())));
}

#[test]
fn kube_config_present_empty_env_falls_back_to_home_file() {
    let dir = tempdir().unwrap();
    let kube_dir = dir.path().join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    std::fs::write(kube_dir.join("config"), "apiVersion: v1\n").unwrap();

    assert!(super::kube_config_present_from(
        Some(OsStr::new("")),
        Some(dir.path())
    ));
}

use super::git_status::fetch_git_status_sync;
use super::runtime::PromptEnvironment;
use super::runtime::{PromptRuntimeIdentity, PromptRuntimeSnapshot};
use super::version_probes::{fetch_aws_profile_from, resolve_aws_profile};
use super::{PromptProbe, fetch_node_version_async, fetch_python_version_async};
use crate::ProcessEnvGuard;
use crate::environment::Environment;
use parking_lot::RwLock;
use std::sync::Arc;

/// A shell with none of the prompt-relevant keys set, even if the ambient
/// process environment happens to carry them.
fn shell_only_environment() -> std::sync::Arc<parking_lot::RwLock<Environment>> {
    let environment = Environment::new();
    {
        let mut env = environment.write();
        for key in [
            "AWS_PROFILE",
            "AWS_DEFAULT_PROFILE",
            "DOCKER_CONTEXT",
            "KUBECONFIG",
            "HOME",
        ] {
            env.unset_shell_var(key);
        }
    }
    environment
}

#[test]
fn resolve_aws_profile_prefers_the_profile_over_the_default() {
    assert_eq!(
        resolve_aws_profile(Some("shell-profile"), Some("shell-default")),
        Some("shell-profile".to_string())
    );
    assert_eq!(
        resolve_aws_profile(None, Some("shell-default")),
        Some("shell-default".to_string())
    );
    assert_eq!(resolve_aws_profile(None, None), None);
    assert_eq!(
        resolve_aws_profile(Some("   "), Some("shell-default")),
        Some("shell-default".to_string()),
        "a blank profile counts as unset and falls through"
    );
}

#[test]
fn aws_profile_snapshot_wins_over_the_default_profile() {
    let environment = PromptEnvironment {
        aws_profile: Some("shell-profile".to_string()),
        aws_default_profile: Some("shell-default".to_string()),
        ..Default::default()
    };

    assert_eq!(
        fetch_aws_profile_from(&environment),
        Some("shell-profile".to_string())
    );
}

/// A process-only stale `AWS_PROFILE` never reaches the prompt: the shell
/// snapshot says nothing, so the resolver says nothing.
#[test]
fn process_only_aws_profile_is_ignored() {
    let _lock = crate::test_env_lock();
    let environment = shell_only_environment();
    let _stale = ProcessEnvGuard::set("AWS_PROFILE", "stale-profile");
    let _stale_default = ProcessEnvGuard::set("AWS_DEFAULT_PROFILE", "stale-default");

    let snapshot = PromptEnvironment::from_environment(&environment.read());
    assert_eq!(snapshot.aws_profile, None);
    assert_eq!(snapshot.aws_default_profile, None);
    assert_eq!(fetch_aws_profile_from(&snapshot), None);
}

/// A shell `DOCKER_CONTEXT` is used as-is, without spawning `docker`.
#[test]
fn shell_docker_context_is_used_without_a_subprocess() {
    let _lock = crate::test_env_lock();
    let environment = shell_only_environment();
    environment
        .write()
        .set_shell_var("DOCKER_CONTEXT".to_string(), "shell-context".to_string());
    let _stale = ProcessEnvGuard::set("DOCKER_CONTEXT", "stale-context");

    let snapshot = PromptEnvironment::from_environment(&environment.read());
    assert_eq!(snapshot.docker_context.as_deref(), Some("shell-context"));
}

/// A shell-level unset of `DOCKER_CONTEXT` does not resurrect the stale
/// process value in the snapshot.
#[test]
fn unset_docker_context_does_not_resurrect_the_process_value() {
    let _lock = crate::test_env_lock();
    let environment = shell_only_environment();
    let _stale = ProcessEnvGuard::set("DOCKER_CONTEXT", "stale-context");

    let snapshot = PromptEnvironment::from_environment(&environment.read());
    assert_eq!(snapshot.docker_context, None);
}

/// A shell `DOCKER_CONTEXT` enables the docker gate without needing the
/// `docker` binary to be present.
#[test]
fn shell_docker_context_enables_the_docker_gate() {
    use super::runtime::PromptRuntimeSnapshot;
    use super::version_probes::should_attempt_docker_context_check_from;
    let _lock = crate::test_env_lock();
    let environment = shell_only_environment();
    environment
        .write()
        .set_shell_var("DOCKER_CONTEXT".to_string(), "shell-context".to_string());

    let runtime = PromptRuntimeSnapshot::from_environment(&environment.read(), PathBuf::from("/"));
    assert!(should_attempt_docker_context_check_from(&runtime));
}

/// The snapshot's shell `HOME` backs the `~/.kube/config` fallback, and an
/// explicit shell `KUBECONFIG` wins over it.
#[test]
fn kube_snapshot_uses_shell_home_and_kubeconfig() {
    use super::version_probes::kube_config_present_with;
    let dir = tempdir().unwrap();
    let kube_dir = dir.path().join(".kube");
    std::fs::create_dir_all(&kube_dir).unwrap();
    std::fs::write(kube_dir.join("config"), "apiVersion: v1\n").unwrap();

    let with_home = PromptEnvironment {
        home: Some(dir.path().to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert!(kube_config_present_with(&with_home));

    let empty = tempdir().unwrap();
    let without_home_config = PromptEnvironment {
        home: Some(empty.path().to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert!(!kube_config_present_with(&without_home_config));

    let config = dir.path().join("kubeconfig");
    std::fs::write(&config, "apiVersion: v1\n").unwrap();
    let with_explicit = PromptEnvironment {
        kubeconfig: Some(config.to_string_lossy().into_owned()),
        home: Some(empty.path().to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert!(kube_config_present_with(&with_explicit));
}

#[test]
fn kubeconfig_helper_consumes_the_supplied_shell_value() {
    let dir = tempdir().unwrap();
    let config = dir.path().join("kubeconfig");
    std::fs::write(&config, "apiVersion: v1\n").unwrap();

    assert!(super::kube_config_present_from(
        Some(config.as_os_str()),
        None
    ));
    assert!(!super::kube_config_present_from(
        Some(std::ffi::OsStr::new("/missing/kubeconfig")),
        None
    ));
}

/// Write a Unix executable script for probe tests.
fn write_executable(path: &std::path::Path, body: &str) {
    std::fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).unwrap();
}

/// Drive a probe future inside a sync test so the process-environment lock
/// stays held for the whole probe (`clippy::await_holding_lock` forbids
/// holding the sync guard across `.await`).
fn block_on_probe<Fut>(future: Fut) -> Fut::Output
where
    Fut: std::future::Future,
{
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("prompt probe test runtime")
        .block_on(future)
}

/// A shell with none of the prompt-relevant keys set plus a logical PATH.
/// The process environment may still hold stale values; the snapshot must
/// never see them.
fn prompt_test_environment(logical_path: &str) -> Arc<RwLock<Environment>> {
    let environment = shell_only_environment();
    environment
        .write()
        .set_shell_var("PATH".to_string(), logical_path.to_string());
    environment
}

fn runtime_for(environment: &Arc<RwLock<Environment>>) -> PromptRuntimeSnapshot {
    PromptRuntimeSnapshot::from_environment(&environment.read(), PathBuf::from("/"))
}

/// The logical PATH wins over a stale process-global PATH: the prompt sees
/// the same `node` the shell would execute.
#[test]
fn logical_path_wins_over_process_path() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_executable(&logical.path().join("node"), "#!/bin/sh\necho v99.0.0\n");
    write_executable(&process.path().join("node"), "#!/bin/sh\necho v1.0.0\n");

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = runtime_for(&environment);
    assert_eq!(
        block_on_probe(fetch_node_version_async(&runtime)).as_deref(),
        Some("v99.0.0")
    );
}

/// A command that exists only on the process-global PATH is invisible to
/// the prompt: no process-global fallback.
#[test]
fn process_only_command_is_invisible() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_executable(&process.path().join("node"), "#!/bin/sh\necho v1.0.0\n");

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = runtime_for(&environment);
    assert_eq!(runtime.resolve_program("node"), None);
    assert_eq!(block_on_probe(fetch_node_version_async(&runtime)), None);
}

/// A non-executable PATH candidate is skipped, and the first executable in
/// PATH order wins.
#[test]
fn nonexecutable_candidate_is_skipped_in_path_order() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    std::fs::write(first.join("node"), "#!/bin/sh\necho v1.0.0\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(first.join("node")).unwrap().permissions();
    permissions.set_mode(0o644);
    std::fs::set_permissions(first.join("node"), permissions).unwrap();
    write_executable(&second.join("node"), "#!/bin/sh\necho v2.0.0\n");

    let path_value = format!("{}:{}", first.display(), second.display());
    let environment = prompt_test_environment(&path_value);
    let runtime = runtime_for(&environment);
    assert_eq!(
        runtime.resolve_program("node").as_deref(),
        Some(second.join("node").as_path())
    );
}

/// When every candidate is executable, PATH order decides.
#[test]
fn path_order_is_preserved() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    write_executable(&first.join("node"), "#!/bin/sh\necho v1.0.0\n");
    write_executable(&second.join("node"), "#!/bin/sh\necho v2.0.0\n");

    let path_value = format!("{}:{}", first.display(), second.display());
    let environment = prompt_test_environment(&path_value);
    let runtime = runtime_for(&environment);
    assert_eq!(
        runtime.resolve_program("node").as_deref(),
        Some(first.join("node").as_path())
    );
}

/// A name containing `/` bypasses PATH search, like the shell's own
/// lookup: a pathname must never resolve against snapshot directories.
#[test]
fn slash_containing_name_bypasses_path_search() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    write_executable(&sub.join("node"), "#!/bin/sh\necho v1.0.0\n");

    let environment = prompt_test_environment(&dir.path().to_string_lossy());
    let runtime = PromptRuntimeSnapshot::from_environment(&environment.read(), dir.path().into());
    assert_eq!(runtime.resolve_program("sub/node"), None);
    assert_eq!(runtime.resolve_program("./node"), None);
    assert!(runtime.command("sub/node").is_none());
}

/// A symlinked executable resolves and spawns through the link.
#[test]
fn symlinked_executable_is_resolved() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let real = dir.path().join("real-node");
    write_executable(&real, "#!/bin/sh\necho v9.9.9\n");
    let link = dir.path().join("node");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let environment = prompt_test_environment(&dir.path().to_string_lossy());
    let runtime = runtime_for(&environment);
    assert_eq!(
        runtime.resolve_program("node").as_deref(),
        Some(link.as_path())
    );
    assert_eq!(
        block_on_probe(fetch_node_version_async(&runtime)).as_deref(),
        Some("v9.9.9")
    );
}

/// A relative PATH entry resolves against the snapshot cwd, not the
/// process cwd or any later state.
#[test]
fn relative_path_entry_resolves_against_snapshot_cwd() {
    let _lock = crate::test_env_lock();
    let root = tempdir().unwrap();
    let project_a = root.path().join("project-a");
    let project_b = root.path().join("project-b");
    std::fs::create_dir_all(project_a.join("bin")).unwrap();
    std::fs::create_dir_all(project_b.join("bin")).unwrap();
    write_executable(
        &project_a.join("bin").join("node"),
        "#!/bin/sh\necho v18.0.0\n",
    );
    write_executable(
        &project_b.join("bin").join("node"),
        "#!/bin/sh\necho v24.0.0\n",
    );

    let environment = prompt_test_environment("bin");
    let runtime = PromptRuntimeSnapshot::from_environment(&environment.read(), project_a.clone());
    assert_eq!(runtime.current_dir(), project_a.as_path());
    assert_eq!(
        runtime.resolve_program("node").as_deref(),
        Some(project_a.join("bin").join("node").as_path())
    );
    assert_eq!(
        block_on_probe(fetch_node_version_async(&runtime)).as_deref(),
        Some("v18.0.0")
    );
}

/// An exported logical variable reaches the probe child; a stale process
/// value does not leak through.
#[test]
fn child_env_carries_exported_marker() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    write_executable(
        &dir.path().join("docker"),
        "#!/bin/sh\nprintf '%s\\n' \"${DOGESH_PROMPT_MARKER-unset}\"\n",
    );

    let environment = prompt_test_environment(&dir.path().to_string_lossy());
    environment
        .write()
        .set_and_export_shell_var("DOGESH_PROMPT_MARKER".to_string(), "logical".to_string());
    let _stale = ProcessEnvGuard::set("DOGESH_PROMPT_MARKER", "stale");

    let runtime = runtime_for(&environment);
    let mut command = runtime
        .command("docker")
        .expect("logical docker must resolve");
    let output = block_on_probe(async move { command.output().await }).unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "logical");
}

/// A logical unset stays unset in the child even when the process
/// environment still holds the stale value.
#[test]
fn logical_unset_prevents_resurrection() {
    let _lock = crate::test_env_lock();
    let _stale = ProcessEnvGuard::set("DOGESH_PROMPT_MARKER", "stale");
    // The shell imports the stale value at startup, then the user unsets it.
    let environment = Environment::new();
    {
        let mut env = environment.write();
        env.unset_shell_var("DOGESH_PROMPT_MARKER");
    }

    let dir = tempdir().unwrap();
    write_executable(
        &dir.path().join("docker"),
        "#!/bin/sh\nprintf '%s\\n' \"${DOGESH_PROMPT_MARKER-unset}\"\n",
    );
    environment.write().set_shell_var(
        "PATH".to_string(),
        dir.path().to_string_lossy().into_owned(),
    );

    let runtime = runtime_for(&environment);
    assert!(!runtime.child_env().contains_key("DOGESH_PROMPT_MARKER"));
    let mut command = runtime
        .command("docker")
        .expect("logical docker must resolve");
    let output = block_on_probe(async move { command.output().await }).unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "unset");
}

/// A same-session PATH mutation makes `kubectl` visible immediately: no
/// process-lifetime availability cache may pin the old answer.
#[test]
fn path_mutation_makes_kubectl_visible() {
    use super::version_probes::should_attempt_k8s_context_check_with;
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let bindir = dir.path().join("bin");
    let kubedir = dir.path().join("kubedir");
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::create_dir_all(&kubedir).unwrap();
    write_executable(&kubedir.join("kubectl"), "#!/bin/sh\nexit 0\n");
    let kubeconfig = dir.path().join("kubeconfig");
    std::fs::write(&kubeconfig, "apiVersion: v1\n").unwrap();

    let environment = prompt_test_environment(&bindir.to_string_lossy());
    environment.write().set_shell_var(
        "KUBECONFIG".to_string(),
        kubeconfig.to_string_lossy().into_owned(),
    );

    let before = runtime_for(&environment);
    assert_eq!(before.resolve_program("kubectl"), None);
    assert!(!should_attempt_k8s_context_check_with(&before));

    environment
        .write()
        .insert_path_entry(0, &kubedir.to_string_lossy());

    let after = runtime_for(&environment);
    assert_eq!(
        after.resolve_program("kubectl").as_deref(),
        Some(kubedir.join("kubectl").as_path())
    );
    assert!(should_attempt_k8s_context_check_with(&after));
}

/// Docker availability follows the logical PATH dynamically.
#[test]
fn docker_availability_is_dynamic() {
    use super::version_probes::should_attempt_docker_context_check_from;
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    let bindir = dir.path().join("bin");
    let dockdir = dir.path().join("dockdir");
    std::fs::create_dir_all(&bindir).unwrap();
    std::fs::create_dir_all(&dockdir).unwrap();
    write_executable(&dockdir.join("docker"), "#!/bin/sh\nexit 0\n");

    let environment = prompt_test_environment(&bindir.to_string_lossy());

    let before = runtime_for(&environment);
    assert!(!should_attempt_docker_context_check_from(&before));

    environment
        .write()
        .insert_path_entry(0, &dockdir.to_string_lossy());

    let after = runtime_for(&environment);
    assert!(should_attempt_docker_context_check_from(&after));
}

/// `python3` missing from the logical PATH falls back to the logical
/// `python`, never to a process-global `python3`.
#[test]
fn python_falls_back_to_logical_python() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_executable(
        &logical.path().join("python"),
        "#!/bin/sh\necho 'Python 3.99.0'\n",
    );
    write_executable(
        &process.path().join("python3"),
        "#!/bin/sh\necho 'Python 1.0.0'\n",
    );

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = runtime_for(&environment);
    assert_eq!(runtime.resolve_program("python3"), None);
    assert_eq!(
        block_on_probe(fetch_python_version_async(&runtime)).as_deref(),
        Some("3.99.0")
    );
}

/// An unexported logical PATH still drives resolution, but never leaks
/// into the child environment.
#[test]
fn unexported_path_resolves_but_stays_out_of_child_env() {
    let _lock = crate::test_env_lock();
    let dir = tempdir().unwrap();
    write_executable(&dir.path().join("node"), "#!/bin/sh\necho v7.7.7\n");

    let environment = shell_only_environment();
    {
        let mut env = environment.write();
        // Drop any inherited export bit, then set the value unexported.
        env.unset_shell_var("PATH");
        env.set_shell_var(
            "PATH".to_string(),
            dir.path().to_string_lossy().into_owned(),
        );
    }

    let runtime = runtime_for(&environment);
    assert!(!runtime.child_env().contains_key("PATH"));
    assert_eq!(
        block_on_probe(fetch_node_version_async(&runtime)).as_deref(),
        Some("v7.7.7")
    );
}

fn node_project_prompt() -> (Prompt, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{\"name\":\"demo\"}").unwrap();
    let prompt = Prompt::new(dir.path().to_path_buf(), "🐕 < ".to_string());
    (prompt, dir)
}

fn runtime_identity(
    path_generation: u64,
    cwd: &std::path::Path,
    child_env: &[(&str, &str)],
    prompt_env: PromptEnvironment,
) -> PromptRuntimeIdentity {
    PromptRuntimeIdentity {
        path_generation,
        current_dir: cwd.to_path_buf(),
        child_env: std::sync::Arc::new(
            child_env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        ),
        environment: prompt_env,
    }
}

fn prompt_env_with_aws(profile: Option<&str>) -> PromptEnvironment {
    PromptEnvironment {
        aws_profile: profile.map(str::to_string),
        ..Default::default()
    }
}

/// A PATH generation change drops all runtime-scoped caches including the
/// AWS profile: the new runtime identity must recompute everything.
#[test]
fn path_generation_invalidates_version_caches() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    prompt.update_node_version(Some("v18.0.0".to_string()));
    prompt.update_docker_context(Some("old-context".to_string()));
    prompt.update_aws_profile(Some("shell-profile".to_string()));
    assert!(!prompt.needs_node_check());

    prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));

    assert_eq!(prompt.node_version_cache, None);
    assert_eq!(prompt.docker_context_cache, None);
    assert!(prompt.needs_node_check());
    // Runtime identity scope includes the AWS cache: a generation change
    // clears it so the next tick recomputes from current variables.
    assert_eq!(prompt.aws_profile_cache, None);
}

/// Re-observing the same generation keeps caches: no re-probe every tick.
#[test]
fn same_generation_keeps_caches() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    prompt.update_node_version(Some("v18.0.0".to_string()));

    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));

    assert_eq!(prompt.node_version_cache.as_deref(), Some("v18.0.0"));
    assert!(!prompt.needs_node_check());
}

/// A PATH generation change resets failure backoff so a newly added tool
/// is probed immediately instead of after the old backoff delay.
#[test]
fn path_generation_resets_failure_backoff() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    prompt.mark_node_check_failed();
    assert!(!prompt.needs_node_check());

    prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));

    assert!(prompt.needs_node_check());
}

/// Same field values are equal even when the child-env insertion order
/// differs: HashMap equality is order-independent.
#[test]
fn identity_equality_ignores_insertion_order() {
    let cwd = std::path::PathBuf::from("/project-a");
    let left = runtime_identity(
        10,
        &cwd,
        &[("A", "1"), ("B", "2")],
        PromptEnvironment::default(),
    );
    let right = runtime_identity(
        10,
        &cwd,
        &[("B", "2"), ("A", "1")],
        PromptEnvironment::default(),
    );
    assert_eq!(left, right);
}

#[test]
fn cwd_change_is_an_identity_change() {
    let _lock = crate::test_env_lock();
    let (mut prompt, _project_dir) = node_project_prompt();
    let epoch_a = prompt.observe_runtime_identity(runtime_identity(
        10,
        std::path::Path::new("/project-a"),
        &[],
        PromptEnvironment::default(),
    ));
    prompt.update_node_version(Some("v24.0.0".to_string()));
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        10,
        std::path::Path::new("/project-b"),
        &[],
        PromptEnvironment::default(),
    ));
    assert_ne!(epoch_a, epoch_b);
    assert_eq!(prompt.node_version_cache, None);
}

#[test]
fn exported_env_change_is_an_identity_change() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[("RUSTUP_TOOLCHAIN", "stable")],
        PromptEnvironment::default(),
    ));
    prompt.update_node_version(Some("v24.0.0".to_string()));
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[("RUSTUP_TOOLCHAIN", "nightly")],
        PromptEnvironment::default(),
    ));
    assert_eq!(prompt.node_version_cache, None);
    assert!(prompt.needs_node_check());
}

/// AWS profile lives in PromptEnvironment, not PATH generation: a profile
/// change invalidates the AWS cache so the next tick recomputes it.
#[test]
fn aws_identity_change_invalidates_cache() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        prompt_env_with_aws(Some("development")),
    ));
    prompt.update_aws_profile(Some("development".to_string()));
    assert!(!prompt.should_check_aws());

    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        prompt_env_with_aws(Some("production")),
    ));
    assert_eq!(prompt.aws_profile_cache, None);
    assert!(prompt.should_check_aws());
}

#[test]
fn docker_context_change_invalidates_cache() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let docker_dev = PromptEnvironment {
        docker_context: Some("desktop-linux".to_string()),
        ..Default::default()
    };
    let docker_remote = PromptEnvironment {
        docker_context: Some("remote".to_string()),
        ..Default::default()
    };
    prompt.observe_runtime_identity(runtime_identity(10, &cwd, &[], docker_dev));
    prompt.update_docker_context(Some("desktop-linux".to_string()));
    prompt.observe_runtime_identity(runtime_identity(10, &cwd, &[], docker_remote));
    assert_eq!(prompt.docker_context_cache, None);
}

#[test]
fn kubeconfig_change_invalidates_k8s_cache() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let kube_a = PromptEnvironment {
        kubeconfig: Some("/a/config".to_string()),
        ..Default::default()
    };
    let kube_b = PromptEnvironment {
        kubeconfig: Some("/b/config".to_string()),
        ..Default::default()
    };
    prompt.observe_runtime_identity(runtime_identity(10, &cwd, &[], kube_a));
    prompt.update_k8s_info(Some("ctx-a".to_string()), Some("ns-a".to_string()));
    prompt.observe_runtime_identity(runtime_identity(10, &cwd, &[], kube_b));
    assert_eq!(prompt.k8s_context_cache, None);
    assert_eq!(prompt.k8s_namespace_cache, None);
}

/// AWS stale-cache regression: observing identity B after caching under
/// identity A clears the cache so refresh recomputes from B's variables.
#[test]
fn aws_stale_cache_regression() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        prompt_env_with_aws(Some("development")),
    ));
    prompt.update_aws_profile(Some("development".to_string()));

    prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        prompt_env_with_aws(Some("production")),
    ));
    assert_eq!(prompt.aws_profile_cache, None);
    // The next refresh recomputes from B's variables.
    let profile =
        super::version_probes::fetch_aws_profile_from(&prompt_env_with_aws(Some("production")));
    prompt.update_aws_profile(profile);
    assert_eq!(prompt.aws_profile_cache.as_deref(), Some("production"));
}

/// Same identity preserves caches, backoff, and epoch across ticks.
#[test]
fn same_identity_preserves_caches_backoff_and_epoch() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let identity = || runtime_identity(10, &cwd, &[], PromptEnvironment::default());
    let epoch_a = prompt.observe_runtime_identity(identity());
    prompt.update_node_version(Some("v24.0.0".to_string()));
    prompt.update_docker_context(Some("ctx".to_string()));
    let epoch_b = prompt.observe_runtime_identity(identity());
    assert_eq!(epoch_a, epoch_b);
    assert_eq!(prompt.node_version_cache.as_deref(), Some("v24.0.0"));
    assert_eq!(prompt.docker_context_cache.as_deref(), Some("ctx"));

    // Backoff also survives: a failed check stays gated on re-observe.
    prompt.node_version_cache = None;
    prompt.mark_node_check_failed();
    assert!(!prompt.needs_node_check());
    let epoch_c = prompt.observe_runtime_identity(identity());
    assert_eq!(epoch_b, epoch_c);
    assert!(!prompt.needs_node_check());
}

/// A → B → A yields three distinct epochs: the first A probe can never
/// publish over the final A runtime.
#[test]
fn epoch_handles_a_b_a() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch_a1 = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_a1));
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert_ne!(epoch_a1, epoch_b);
    let epoch_a2 = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert_ne!(epoch_a1, epoch_a2);
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_a2));
    assert!(!prompt.finish_probe(PromptProbe::Node, epoch_a1));
    assert!(prompt.finish_probe(PromptProbe::Node, epoch_a2));
}

#[test]
fn duplicate_same_epoch_probe_is_rejected() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch));
    assert!(!prompt.try_begin_probe(PromptProbe::Node, epoch));
}

#[test]
fn new_epoch_can_start_probe_immediately() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch_a = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_a));
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_b));
}

/// A stale completion must not clear the current epoch's in-flight slot.
#[test]
fn stale_completion_keeps_current_slot() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch_a = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_a));
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_b));
    assert!(!prompt.finish_probe(PromptProbe::Node, epoch_a));
    // Epoch B still owns its slot: duplicate begin is rejected.
    assert!(!prompt.try_begin_probe(PromptProbe::Node, epoch_b));
    assert!(prompt.finish_probe(PromptProbe::Node, epoch_b));
}

#[test]
fn current_completion_frees_slot() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch));
    assert!(prompt.finish_probe(PromptProbe::Node, epoch));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch));
}

/// A stale-epoch failure must not apply backoff to the current runtime.
#[test]
fn stale_failure_does_not_apply_backoff() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch_a = prompt.observe_runtime_identity(runtime_identity(
        10,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_a));
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_b));
    // Epoch A fails after B started: finish() is false, so the caller
    // must not call mark_node_check_failed(); B stays ready.
    assert!(!prompt.finish_probe(PromptProbe::Node, epoch_a));
    assert!(prompt.needs_node_check());
}

/// A current-epoch failure applies backoff; an identity change clears it.
#[test]
fn current_failure_applies_backoff_until_identity_change() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        11,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Node, epoch_b));
    assert!(prompt.finish_probe(PromptProbe::Node, epoch_b));
    prompt.mark_node_check_failed();
    assert!(!prompt.needs_node_check());

    prompt.observe_runtime_identity(runtime_identity(
        12,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.needs_node_check());
}

/// Fake `git` for runtime-authority tests: answers `status --porcelain=2
/// --branch` with a canned branch and `rev-parse --show-toplevel` with a
/// marker, so tests can tell logical git A apart from process git B.
fn write_fake_git(dir: &std::path::Path, branch: &str) {
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = \"-C\" ]; then shift 2; fi\nif [ \"$1\" = \"--no-optional-locks\" ]; then shift; fi\ncase \"$1\" in\n  status) printf '# branch.head {branch}\\n';;\n  rev-parse) printf '%s\\n' \"$MARKER_ROOT\";;\nesac\n"
    );
    write_executable(&dir.join("git"), &body);
}

fn git_runtime_for(
    environment: &Arc<RwLock<Environment>>,
    cwd: &std::path::Path,
) -> PromptRuntimeSnapshot {
    PromptRuntimeSnapshot::from_environment(&environment.read(), cwd.to_path_buf())
}

/// The logical `git` wins over a stale process-global `git` for the sync
/// fetch: same binary the shell would run.
#[test]
fn sync_git_status_uses_logical_git_only() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_fake_git(logical.path(), "logical-branch");
    write_fake_git(process.path(), "process-branch");

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = git_runtime_for(&environment, logical.path());
    let status = fetch_git_status_sync(&runtime, logical.path()).expect("logical git must run");
    assert_eq!(status.branch, "logical-branch");
}

/// The async fetch shares the same runtime authority: no process fallback.
#[test]
fn async_git_status_uses_logical_git_only() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_fake_git(logical.path(), "logical-branch");
    write_fake_git(process.path(), "process-branch");

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = git_runtime_for(&environment, logical.path());
    let status = block_on_probe(super::fetch_git_status_async(&runtime, logical.path()))
        .expect("logical git must run");
    assert_eq!(status.branch, "logical-branch");
}

/// A `git` that exists only on the process-global PATH is invisible: both
/// fetches return `None` instead of leaking it in.
#[test]
fn process_only_git_is_invisible_to_status_fetches() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_fake_git(process.path(), "process-branch");

    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());

    let runtime = git_runtime_for(&environment, logical.path());
    assert!(fetch_git_status_sync(&runtime, logical.path()).is_none());
    assert!(block_on_probe(super::fetch_git_status_async(&runtime, logical.path())).is_none());
}

/// The git-root fallback resolves `git` through the same snapshot: the
/// pure `.git` marker walk needs no binary, and the `rev-parse` fallback
/// never consults the process PATH.
#[test]
fn git_root_fallback_uses_logical_git_only() {
    let _lock = crate::test_env_lock();
    let logical = tempdir().unwrap();
    let process = tempdir().unwrap();
    write_fake_git(logical.path(), "logical-branch");
    write_fake_git(process.path(), "process-branch");

    // Test the command boundary directly: host ancestors may contain .git.
    let work = tempdir().unwrap();
    let environment = prompt_test_environment(&logical.path().to_string_lossy());
    let _stale_path = ProcessEnvGuard::prepend_path(process.path());
    // The marker travels through the logical child environment (exported),
    // never the process environment: isolation keeps process values out.
    environment.write().set_and_export_shell_var(
        "MARKER_ROOT".to_string(),
        work.path().to_string_lossy().into_owned(),
    );

    let runtime = std::sync::Arc::new(git_runtime_for(&environment, work.path()));
    let root = super::git_status::find_git_root_via_command(&runtime).map(PathBuf::from);
    assert_eq!(root, Some(work.path().to_path_buf()));
}

#[test]
fn git_root_marker_precedes_command_fallback() {
    let root = tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    std::fs::write(root.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let work = root.path().join("unmarked/child");
    std::fs::create_dir_all(&work).unwrap();
    let environment = prompt_test_environment("");
    let runtime = Arc::new(git_runtime_for(&environment, &work));
    assert_eq!(
        block_on_probe(super::find_git_root_async(runtime)),
        Some(root.path().to_path_buf())
    );
}

#[test]
fn changing_directory_selects_nearest_git_root_before_rendering() {
    let temp = tempdir().unwrap();
    let outer = temp.path();
    let inner = outer.join("projects/inner");
    let child = inner.join("src");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::create_dir(outer.join(".git")).unwrap();
    std::fs::create_dir(inner.join(".git")).unwrap();
    std::fs::write(inner.join(".git/HEAD"), "ref: refs/heads/develop\n").unwrap();

    let mut prompt = Prompt::new(outer.to_owned(), "> ".into());
    assert_ne!(prompt.git_root_path().as_deref(), Some(outer));
    prompt.set_current(&child);
    assert_eq!(prompt.git_root_path().as_deref(), Some(inner.as_path()));
    assert_eq!(prompt.get_head_branch().as_deref(), Some("develop"));

    std::fs::write(outer.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    prompt.set_current(outer);
    assert_eq!(prompt.get_head_branch().as_deref(), Some("main"));
    prompt.set_current(&child);
    assert_eq!(prompt.get_head_branch().as_deref(), Some("develop"));
}

#[test]
fn head_branch_handles_non_hash_text_without_slicing_utf8() {
    let root = tempdir().unwrap();
    let git_dir = root.path().join(".git");
    std::fs::create_dir(&git_dir).unwrap();
    let head = git_dir.join("HEAD");
    std::fs::write(&head, "作業中\n").unwrap();
    let prompt = Prompt::new(root.path().to_owned(), "> ".into());
    assert_eq!(prompt.get_head_branch().as_deref(), Some("DETACHED"));

    std::fs::write(&head, "ref: refs/heads/作業中\n").unwrap();
    assert_eq!(prompt.get_head_branch().as_deref(), Some("作業中"));
    std::fs::write(&head, "0123456789abcdef0123456789abcdef01234567\n").unwrap();
    assert_eq!(prompt.get_head_branch().as_deref(), Some("0123456"));
}

/// Stale git refreshes never overwrite a newer runtime: the Git probe
/// shares the prompt's epoch discipline, so a delayed task from runtime A
/// cannot publish over runtime B. Deterministic — no sleeps, the lifecycle
/// decides.
#[test]
fn stale_git_probe_cannot_overwrite_newer_runtime() {
    let _lock = crate::test_env_lock();
    let (mut prompt, project_dir) = node_project_prompt();
    let cwd = project_dir.path().to_path_buf();

    let epoch_a = prompt.observe_runtime_identity(runtime_identity(
        21,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Git, epoch_a));

    // Runtime moves on (cd / PATH change) while A's git task is in flight.
    let epoch_b = prompt.observe_runtime_identity(runtime_identity(
        22,
        &cwd,
        &[],
        PromptEnvironment::default(),
    ));
    assert!(prompt.try_begin_probe(PromptProbe::Git, epoch_b));

    // A's late completion is stale: it must neither publish nor clear B's
    // in-flight slot.
    assert!(!prompt.finish_probe(PromptProbe::Git, epoch_a));
    assert!(!prompt.try_begin_probe(PromptProbe::Git, epoch_b));
    assert!(prompt.finish_probe(PromptProbe::Git, epoch_b));
}
