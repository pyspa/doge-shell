use super::*;
use crate::{environment::Environment, shell::Shell};
use std::os::unix::fs::PermissionsExt;

fn checkout_fixture() -> tempfile::TempDir {
    let bin = tempfile::tempdir().unwrap();
    let command = bin.path().join("git");
    std::fs::write(
        &command,
        r#"#!/bin/sh
if [ "$1" = for-each-ref ] && [ "$3" = refs/heads ]; then echo zzprobe_branch; fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[tokio::test]
async fn file_only_git_arguments_return_paths_on_the_first_collection() {
    let dir = tempfile::tempdir().unwrap();
    let bin = checkout_fixture();
    std::fs::write(dir.path().join("zzprobe_file"), "").unwrap();
    let env = Environment::new_synthetic();
    env.write().variable_state.paths = vec![bin.path().display().to_string()];
    let mut engine = crate::completion::integrated::IntegratedCompletionEngine::new(env);
    engine.initialize_command_completion().unwrap();
    for input in ["git restore -- zzprobe_", "git checkout -- zzprobe_"] {
        let result = engine
            .complete(input, input.len(), dir.path(), 50, None)
            .await;
        assert_eq!(
            result.disposition,
            CompletionDisposition::Allowed,
            "{input}"
        );
        assert!(result.candidates.iter().any(|c| c.text == "zzprobe_file"));
    }
}

#[tokio::test]
async fn first_tab_waits_for_checkout_refs_before_selecting_a_file() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    let bin = checkout_fixture();
    std::fs::write(dir.path().join("zzprobe_file"), "").unwrap();

    for (input, event) in [
        (
            "git checkout zzprobe_",
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
        ),
        (
            "sudo git checkout zzprobe_",
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        ),
    ] {
        let env = Environment::new_synthetic();
        env.write().variable_state.paths = vec![bin.path().display().to_string()];
        let mut shell = Shell::new(env);
        let mut repl = Repl::new(&mut shell);
        repl.completion_ui
            .integrated_completion
            .initialize_command_completion()
            .unwrap();
        repl.terminal_ui.prompt.write().set_current(dir.path());
        repl.input.reset(input.into());
        // Stop at the selector without opening a terminal UI.
        let flow = repl.handle_key_event(&event).await.unwrap();
        assert_eq!(repl.input.as_str(), input);
        assert!(
            matches!(flow, ReplControlFlow::RunInteractive(_)),
            "{input}"
        );
        let result = super::super::completion_wait::collect(&repl, input, input.len(), dir.path())
            .await
            .unwrap_or_else(|_| panic!("unexpected cancellation: {input}"));
        let mut names: Vec<_> = result.candidates.iter().map(|c| c.text.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["zzprobe_branch", "zzprobe_file"], "{input}");
    }
}

#[tokio::test]
async fn first_tab_waits_for_systemctl_units_instead_of_inserting_directory() {
    for input in ["systemctl restart ", "sudo systemctl restart "] {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("wrong-directory")).unwrap();
        let command = bin.path().join("systemctl");
        std::fs::write(
            &command,
            "#!/bin/sh\nsleep 0.1\nprintf 'cold-test.service loaded active running Test\\n'\n",
        )
        .unwrap();
        std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
        let environment = Environment::new_synthetic();
        {
            let mut env = environment.write();
            env.variable_state.paths = vec![bin.path().display().to_string()];
            env.set_shell_var("DOGESH_COMPLETION_FISH_FALLBACK".into(), "off".into());
        }
        let mut shell = Shell::new(environment);
        let mut repl = Repl::new(&mut shell);
        repl.completion_ui
            .integrated_completion
            .initialize_command_completion()
            .unwrap();
        repl.terminal_ui.prompt.write().set_current(dir.path());
        repl.input.reset(input.into());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), format!("{input}cold-test.service"));
    }
}

#[tokio::test]
async fn unrelated_refresh_does_not_delay_synchronous_dynamic_completion() {
    let bin = tempfile::tempdir().unwrap();
    let command = bin.path().join("systemctl");
    std::fs::write(
        &command,
        "#!/bin/sh\nsleep 0.5\nprintf 'cold-test.service loaded active running Test\\n'\n",
    )
    .unwrap();
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Environment::new_synthetic();
    env.write().variable_state.paths = vec![bin.path().display().to_string()];
    let mut engine = crate::completion::integrated::IntegratedCompletionEngine::new(env);
    engine.initialize_command_completion().unwrap();
    let mut refresh = engine.runtime().subscribe_refresh();
    let input = "systemctl restart ";
    let first = engine
        .complete(input, input.len(), bin.path(), 50, None)
        .await;
    assert_eq!(first.disposition, CompletionDisposition::Pending);
    let other = engine.complete("fg ", 3, bin.path(), 50, None).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), refresh.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other.disposition, CompletionDisposition::Allowed);
}

#[tokio::test]
async fn completion_accuracy_preserves_edits_and_provider_scope() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    std::fs::write(cwd.join("solefile-only"), "").unwrap();
    let cargo = cwd.join("cargo");
    std::fs::write(
        &cargo,
        r#"#!/bin/sh
echo "$*" >> "$0.log"
if [ "$1" = install ]; then echo 'zzinstalled v1.0.0:'; else
echo '{"packages":[{"name":"zzpkg","features":{"alpha":[],"beta":[],"gamma":[]}}]}'
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Environment::new_synthetic();
    env.write().variable_state.paths = vec![cwd.display().to_string()];
    env.write()
        .set_shell_var("DOGESH_COMPLETION_FISH_FALLBACK".into(), "off".into());
    let mut shell = Shell::new(env);
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(cwd);
    for (marked, expected) in [
        (
            "rg --context-sep§XX=\"日本 語\" tail",
            "rg --context-separator§=\"日本 語\" tail",
        ),
        (
            "echo $(rg --context-sep§=KEEP)",
            "echo $(rg --context-separator§=KEEP)",
        ),
        ("cargo build --rel§=bad", "cargo build --rel§=bad"),
        ("cargo uninstall -p zzp§", "cargo uninstall -p zzp§"),
        (
            "cargo uninstall -p zzin§",
            "cargo uninstall -p zzinstalled§",
        ),
        ("cargo uninstall --bin zzp§", "cargo uninstall --bin zzp§"),
        (
            "cargo uninstall --root /other zzin§",
            "cargo uninstall --root /other zzin§",
        ),
        (
            "cargo uninstall -p zzin§ --root=/other",
            "cargo uninstall -p zzin§ --root=/other",
        ),
        (
            "cargo build -F alpha\\ be§,gamma",
            "cargo build -F alpha\\ beta§,gamma",
        ),
        (
            "cargo build -F \"alpha\",be§",
            "cargo build -F \"alpha\",beta§",
        ),
        (
            r#"cargo build -F "be"§,gamma"#,
            r#"cargo build -F "be"§,gamma"#,
        ),
        (
            r#"cargo build -F "be§",gamma"#,
            r#"cargo build -F "beta§",gamma"#,
        ),
        ("cargo build -F alpha,,be§", "cargo build -F alpha,,beta§"),
        ("cargo build -F b\"e§\"", "cargo build -F b\"e§\""),
        (
            "cargo build --features=alpha,be§XX,gamma",
            "cargo build --features=alpha,beta§,gamma",
        ),
        (
            "cargo check -F \"alpha be§ gamma\"",
            "cargo check -F \"alpha beta§ gamma\"",
        ),
        ("cargo run -Fbe§", "cargo run -Fbeta§"),
        (
            "cargo build --features alpha --fea§",
            "cargo build --features alpha --features§",
        ),
        ("env cargo build -p solefi§", "env cargo build -p solefi§"),
        (
            "git remote show upstream solefi§",
            "git remote show upstream solefi§",
        ),
        ("systemctl start solefi§", "systemctl start solefi§"),
        (
            "cargo build -p > solefi§",
            "cargo build -p > solefile-only§",
        ),
    ] {
        repl.input.reset(marked.replace('§', ""));
        repl.input
            .move_to(marked.split_once('§').unwrap().0.chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected.replace('§', ""), "{marked}");
        assert_eq!(
            repl.input.cursor(),
            expected.split_once('§').unwrap().0.chars().count(),
            "{marked}"
        );
        if marked.starts_with("cargo uninstall") {
            assert_eq!(
                std::fs::read_to_string(cwd.join("cargo.log")).unwrap(),
                "install --list\n"
            );
        }
    }
    // Features and packages have independent metadata cache keys.
    let calls = std::fs::read_to_string(cwd.join("cargo.log")).unwrap();
    assert_eq!(
        calls,
        "install --list\nmetadata --no-deps --format-version 1\nmetadata --no-deps --format-version 1\n"
    );
    for (input, expected) in [
        ("cargo build --features \"alpha,be", Some("ta")),
        ("cargo build -p solefi", None),
    ] {
        repl.input.reset(input.into());
        repl.refresh_inline_suggestion(false);
        assert_eq!(repl.inline_suggestion_suffix(), expected);
        assert_eq!(
            std::fs::read_to_string(cwd.join("cargo.log")).unwrap(),
            calls
        );
    }
}

#[tokio::test]
async fn completion_accuracy_checks_history_choice() {
    let mut shell = Shell::new(Environment::new_synthetic());
    let mut history = crate::history::History::new();
    history
        .write_batch(vec![
            ("rg --color=alwrong earlier".into(), 1),
            ("rg --color always earlier".into(), 1),
        ])
        .unwrap();
    shell.cmd_history = Some(std::sync::Arc::new(parking_lot::Mutex::new(history)));
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    for (line, suffix) in [("rg --color=alw", "ays"), ("rg --color alw", "ays earlier")] {
        repl.input.reset(line.into());
        repl.refresh_inline_suggestion(false);
        assert_eq!(repl.inline_suggestion_suffix(), Some(suffix));
    }
}
