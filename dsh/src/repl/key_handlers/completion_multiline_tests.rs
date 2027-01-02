use super::*;
use crate::{environment::Environment, lisp::Value, repl::Repl, shell::Shell};
use std::{cell::RefCell, rc::Rc};

fn fixture_shell() -> Shell {
    let environment = Environment::new_synthetic();
    let mut env = environment.write();
    env.variable_state.paths.clear();
    env.set_shell_var("DOGESH_COMPLETION_FISH_FALLBACK".into(), "off".into());
    drop(env);
    Shell::new(environment)
}

#[tokio::test]
async fn tab_after_a_quoted_open_paren_in_a_shell_group_still_completes_paths() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("doge-file"), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    repl.input.reset("echo ./doge".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    let completed = repl.input.to_string();
    assert!(completed.ends_with("doge-file"));
    repl.input.reset("(echo '('); echo ./doge".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), format!("(echo '('); {completed}"));
}

#[tokio::test]
async fn tab_replaces_only_the_lisp_symbol_and_keeps_undo_and_continuations() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.shell
        .lisp_engine
        .borrow()
        .run("(define 単価 42)")
        .unwrap();
    for (prefix, line, expected) in [
        (
            "",
            "  (list (leng§wrong '(1 2)))",
            "  (list (length '(1 2)))",
        ),
        ("", "(bound§ '単価)", "(bound? '単価)"),
        ("(+ 単価\n", "  単§旧 2)", "  単価 2)"),
        ("(begin ;; (\n", " (defu§)", " (defun)"),
        (
            "(defun 税込 (本体価格)\n",
            "  (+ 本体§旧 10))",
            "  (+ 本体価格 10))",
        ),
        ("(let ((送料 20))\n", "  (+ 送§旧 10))", "  (+ 送料 10))"),
    ] {
        let cursor = line[..line.find('§').unwrap()].chars().count();
        let before = line.replace('§', "");
        repl.state.multiline_buffer = prefix.into();
        repl.input.reset(before.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected);
        assert_eq!(repl.state.multiline_buffer, prefix);
        assert!(repl.input.undo());
        assert_eq!(repl.input.as_str(), before);
        assert_eq!(repl.input.cursor(), cursor);
    }
}

#[tokio::test]
async fn tab_completes_options_after_a_multiline_argument_or_line_splice() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("日\n本")).unwrap();
    std::fs::create_dir(dir.path().join("日\\\n本")).unwrap();
    std::fs::create_dir(dir.path().join("日本")).unwrap();
    for (first_line, current_line, completed) in [
        (
            "git -C \"日",
            "本\" --vers§wrong tail",
            "本\" --version tail",
        ),
        ("git -C '日", "本' --vers§wrong tail", "本' --version tail"),
        ("git \\", "--vers§wrong tail", "--version tail"),
        ("git \\", "  --vers§", "  --version"),
        ("gi\\", "t --vers§", "t --version"),
        ("git -C 日\\", "本 --vers§", "本 --version"),
        ("git -C \"日\\", "本\" --vers§", "本\" --version"),
        ("git -C '日\\", "本' --vers§", "本' --version"),
        ("echo &\\", "& git --vers§", "& git --version"),
        ("echo |\\", "| git --vers§", "| git --version"),
        ("DSH_A\\", "B=x git --vers§", "B=x git --version"),
        ("2>\\", "&1 git --vers§", "&1 git --version"),
        ("2>&\\", "1 git --vers§", "1 git --version"),
        ("2\\", ">&1 git --vers§", ">&1 git --version"),
        (
            "ls '日",
            "本' --color=\"alw§wrong\" tail",
            "本' --color=\"always\" tail",
        ),
    ] {
        let mut shell = fixture_shell();
        let mut repl = Repl::new(&mut shell);
        repl.completion_ui
            .integrated_completion
            .initialize_command_completion()
            .unwrap();
        repl.terminal_ui.prompt.write().set_current(dir.path());
        repl.input.reset(first_line.into());
        super::super::execution::handle_execute(&mut repl)
            .await
            .unwrap();
        let prefix = format!("{first_line}\n");
        assert_eq!(repl.state.multiline_buffer, prefix);

        let cursor = current_line[..current_line.find('§').unwrap()]
            .chars()
            .count();
        let before = current_line.replace('§', "");
        repl.input.reset(before.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), completed, "{first_line:?}");
        assert_eq!(repl.state.multiline_buffer, prefix);
        assert!(repl.input.undo());
        assert_eq!(repl.input.as_str(), before);
        assert_eq!(repl.input.cursor(), cursor);
    }
}

#[tokio::test]
async fn tab_uses_logical_invocation_for_legacy_completion() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    let prefix = "multiline_probe '日\n";
    let before = "本' \"界wrong\" tail";
    let expected_argument = completion::replace_space(&format!("{prefix}{before}"));
    {
        let engine = repl.shell.lisp_engine.borrow();
        engine.env.borrow_mut().define(
            "check-multiline-completion-input".into(),
            Value::NativeClosure(Rc::new(RefCell::new(move |_, args| {
                assert_eq!(args, [Value::String(expected_argument.clone())]);
                Ok(Value::List(
                    [Value::String("界 hello".into())].into_iter().collect(),
                ))
            }))),
        );
        let callback = engine
            .run("(lambda (input) (check-multiline-completion-input input))")
            .unwrap();
        engine
            .env
            .borrow()
            .autocompletion
            .borrow_mut()
            .push(completion::AutoComplete {
                target: "multiline_probe".into(),
                cmd: None,
                func: Some(callback),
                candidates: None,
            });
    }
    repl.state.multiline_buffer = prefix.into();
    repl.input.reset(before.into());
    repl.input.move_to("本' \"界".chars().count());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "本' \"界 hello\" tail");
    assert_eq!(repl.state.multiline_buffer, prefix);
}

#[tokio::test]
async fn tab_leaves_spanning_tokens_and_suppressed_regions_intact() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("界-fixture.txt");
    std::fs::write(&file, "fixture").unwrap();
    let query = file.to_str().unwrap().trim_end_matches(".txt");
    for (prefix, line) in [
        ("bg > \"日\n", format!("{query}\"")),
        ("git --ver\\\n", "s".into()),
        ("bg \\\n", format!("# {query}")),
        ("echo |:\n", format!(" select {query}")),
        ("echo |\\\n", format!(": select {query}")),
        ("echo |\\\n", format!("> {query}")),
        ("echo |\\\n", format!("& {query}")),
        ("echo 日 |\n", format!(" bg 2>&{query}")),
        ("echo 2>\\\n", "&1".into()),
        ("echo 2>&\\\n", "1".into()),
        ("echo 2<\\\n", "&0".into()),
        ("2>\\\n", "&1§ git --vers".into()),
    ] {
        let mut shell = fixture_shell();
        let mut repl = Repl::new(&mut shell);
        repl.state.multiline_buffer = prefix.into();
        let cursor = line[..line.find('§').unwrap_or(line.len())].chars().count();
        let line = line.replace('§', "");
        repl.input.reset(line.clone());
        repl.input.move_to(cursor);
        assert!(
            handle_trigger_completion(&mut repl)
                .await
                .unwrap()
                .is_none(),
            "{prefix:?}{line}"
        );
        assert_eq!(repl.input.as_str(), line);
        assert_eq!(repl.input.cursor(), cursor);
        assert_eq!(repl.state.multiline_buffer, prefix);
    }
}

#[tokio::test]
async fn tab_completes_files_after_spliced_redirect_operators() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("界 fixture.txt");
    std::fs::write(&file, "fixture").unwrap();
    let partial = file.to_str().unwrap().trim_end_matches(".txt");
    for (previous, operator) in [("bg >\\\n", ">"), ("bg &\\\n", ">>"), (">\\\n", ">")] {
        let mut shell = fixture_shell();
        let mut repl = Repl::new(&mut shell);
        repl.state.multiline_buffer = previous.into();
        repl.input
            .reset(format!("{operator}\"{partial}wrong\" tail"));
        repl.input
            .move_to(format!("{operator}\"{partial}").chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(
            repl.input.as_str(),
            format!("{operator}\"{}\" tail", file.display())
        );
        assert_eq!(repl.state.multiline_buffer, previous);
    }
}

#[test]
fn tab_sends_full_logical_source_and_character_cursor_to_provider_and_hook() {
    let _guard = completion::subprocess::external_process_test_guard();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let mut shell = fixture_shell();
        shell.environment.write().set_shell_var(
            "DOGESH_EXTERNAL_COMPLETER".into(),
            concat!(
                "printf '%s\\000' \"$DOGESH_COMPLETION_INPUT\" ",
                "\"$DOGESH_COMPLETION_CURSOR\" \"$DOGESH_COMPLETION_COMMAND\" ",
                "\"$DOGESH_COMPLETION_CURRENT_TOKEN\" > completion-context; ",
                "printf 'multiline-external-candidate\\n'"
            )
            .into(),
        );
        let mut repl = Repl::new(&mut shell);
        repl.terminal_ui.prompt.write().set_current(dir.path());
        let hook_args = Rc::new(RefCell::new(Vec::new()));
        let captured = Rc::clone(&hook_args);
        let hook = Value::NativeClosure(Rc::new(RefCell::new(move |_, args| {
            *captured.borrow_mut() = args;
            Ok(Value::NIL)
        })));
        repl.shell.lisp_engine.borrow().env.borrow_mut().define(
            "*completion-hooks*".into(),
            Value::List([hook].into_iter().collect()),
        );
        let prefix = "multiline-provider '日\n";
        let line = "本' multiline-external-old tail";
        let cursor = "本' multiline-external".chars().count();
        repl.state.multiline_buffer = prefix.into();
        repl.input.reset(line.into());
        repl.input.move_to(cursor);

        let mut refresh = repl
            .completion_ui
            .integrated_completion
            .runtime()
            .subscribe_refresh();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                handle_trigger_completion(&mut repl).await.unwrap();
                if repl.input.as_str() != line {
                    break;
                }
                refresh.changed().await.unwrap();
            }
        })
        .await
        .unwrap();

        assert_eq!(repl.input.as_str(), "本' multiline-external-candidate tail");
        assert_eq!(repl.state.multiline_buffer, prefix);
        let logical_cursor = prefix.chars().count() + cursor;
        assert_eq!(
            *hook_args.borrow(),
            [
                Value::String(format!("{prefix}{line}")),
                Value::Int(logical_cursor as _)
            ],
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("completion-context")).unwrap(),
            format!(
                "{prefix}{line}\0{}\0multiline-provider\0multiline-external\0",
                logical_cursor,
            )
        );
    });
}

#[tokio::test]
async fn tab_completes_only_the_reference_in_the_editable_line() {
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .set_shell_var("DSH_REFERENCE".into(), "value".into());
    let mut repl = Repl::new(&mut shell);
    for (prefix, marked, expected) in [
        (
            "echo 前 |\n",
            "echo \"設定:$DSH_RE§/src\" tail",
            "echo \"設定:$DSH_REFERENCE/src\" tail",
        ),
        (
            "echo \"説明\n",
            "$DSH_RE§/src\" tail",
            "$DSH_REFERENCE/src\" tail",
        ),
        ("echo \"$DSH_\\\n", "RE§/src\"", "RE/src\""),
        (
            "echo 前 |\n",
            "echo \"設定:$DSH_MISSING§/src\" tail",
            "echo \"設定:$DSH_MISSING/src\" tail",
        ),
    ] {
        repl.state.multiline_buffer = prefix.into();
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let original = marked.replace('§', "");
        repl.input.reset(original.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected);
        assert_eq!(repl.state.multiline_buffer, prefix);
        if expected != original {
            assert!(repl.input.undo());
            assert_eq!(repl.input.as_str(), original);
            assert_eq!(repl.input.cursor(), cursor);
        }
    }
}

#[tokio::test]
async fn tab_completes_a_literal_filename_when_the_user_name_does_not_match() {
    let dir = tempfile::tempdir().unwrap();
    let file = "~dsh-reference-unknown-user.txt";
    std::fs::write(dir.path().join(file), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    repl.input.reset("cat ~dsh-reference-unknown-us".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), format!("cat \\{file}"));
}

#[tokio::test]
async fn directory_arguments_do_not_fall_back_to_regular_files() {
    use crate::{environment::Environment, repl::Repl, shell::Shell};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("probe-file.txt");
    std::fs::write(&path, "").unwrap();
    let prefix = path.to_str().unwrap().trim_end_matches(".txt");
    let mut shell = Shell::new(Environment::new_synthetic());
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    for (command, completes_file) in [("cat ", true), ("cd ", false), ("git -C ", false)] {
        let input = format!("{command}{prefix}");
        repl.input.reset(input.clone());
        repl.print_input(&mut Vec::new(), false, true);
        let right = KeyEvent::new(KeyCode::Right, KeyModifiers::NONE);
        if !completes_file {
            repl.handle_key_event(&right).await.unwrap();
            assert_eq!(repl.input.as_str(), input);
        }
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        repl.handle_key_event(&tab).await.unwrap();
        let expected = if completes_file {
            format!("{input}.txt")
        } else {
            input
        };
        assert_eq!(repl.input.as_str(), expected);
    }

    // Fixed Lisp form names are also ineligible at a directory position.
    repl.input.reset("cd mcp-add-st".into());
    repl.print_input(&mut Vec::new(), false, true);
    assert!(repl.inline_suggestion_suffix().is_none());
}

#[tokio::test]
async fn operand_triggers_distinguish_option_values_patterns_and_exhausted_arguments() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zzprobe.txt"), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for (prefix, suffix) in [
        ("git checkout -b ", ""),
        ("git checkout -B ", ""),
        ("git checkout --orphan ", ""),
        ("git checkout -b topic ", ""),
        ("git checkout -d ", ""),
        ("git checkout -- ", ".txt"),
        ("git switch -f ", ""),
        ("git switch main ", ""),
        ("git switch --orphan topic ", ""),
        ("git checkout -b topic HEAD ", ""),
        ("git -C . checkout -- ", ".txt"),
        ("git clone --depth ", ""),
        ("git clone -b ", ""),
        ("git clone --depth 1 repo ", ""),
        ("git clone --branch main repo ", ""),
        ("git clone repo dest ", ""),
        ("sudo git clone --depth=1 repo dest ", ""),
        ("git clone repo dest > ", ".txt"),
        ("cd repo ", ""),
        ("cd -- repo ", ""),
        ("cd repo > ", ".txt"),
        ("fg %1 ", ""),
        ("jobs -l %1 ", ""),
        ("rg -P ", ""),
        ("rg -U ", ""),
        ("rg --no-ignore ", ""),
        ("rg --line-buffered ", ""),
        ("rg -- --line-buffered ", ".txt"),
        ("rg - ", ".txt"),
        ("rg -PU word ", ".txt"),
        ("rg -aeword ", ".txt"),
        ("rg -e=word ", ".txt"),
        ("rg -d 2 ", ""),
        ("rg -iG*.md ", ""),
        ("rg --iglob foo ", ""),
        ("rg --iglob=foo ", ""),
        ("rg --sort path ", ""),
        ("rg --sortr=modified ", ""),
        ("rg --iglob -- ", ""),
        ("sudo rg --iglob 2>out -e ", ""),
        ("rg --iglob foo word ", ".txt"),
        ("rg -- --iglob ", ".txt"),
        ("grep --include foo ", ""),
        ("grep --include=foo ", ""),
        ("grep --exclude-dir repo ", ""),
        if cfg!(target_os = "macos") {
            ("grep --include-dir ", "")
        } else {
            ("grep --exclude-from ", ".txt")
        },
        if cfg!(target_os = "macos") {
            ("grep --include-dir=", "")
        } else {
            ("grep --exclude-from=", ".txt")
        },
        ("grep --include -e ", ""),
        ("grep --include foo -e pattern ", ".txt"),
        ("grep -q ", ""),
        ("grep -R ", ""),
        ("grep -s ", ""),
        ("grep -- -s ", ".txt"),
        ("grep -A ", ""),
        ("grep -A 2 ", ""),
        ("grep -qRA2 ", ""),
        ("grep -A2 word ", ".txt"),
        ("grep -C 2 ", ""),
        ("grep --context=2 word ", ".txt"),
        (
            if cfg!(target_os = "macos") {
                "grep --context word "
            } else {
                "grep --context 2 word "
            },
            ".txt",
        ),
        ("grep -qRe word ", ".txt"),
        ("grep -seword ", ".txt"),
        ("grep -ie=word ", ".txt"),
        ("grep -sf ", ".txt"),
        ("cat first ", ".txt"),
        ("zzunknown first ", ".txt"),
    ] {
        for event in [
            KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
            KeyEvent::new(KeyCode::Right, KeyModifiers::NONE),
        ] {
            let input = format!("{prefix}zzprobe");
            repl.input.reset(input.clone());
            repl.refresh_inline_suggestion(false);
            if suffix.is_empty() {
                assert!(
                    repl.input.completion.is_none(),
                    "{input}: {:?}",
                    repl.input.completion
                );
            }
            repl.handle_key_event(&event).await.unwrap();
            assert_eq!(
                repl.input.as_str(),
                format!("{input}{suffix}"),
                "{event:?}, {input}"
            );
        }
    }
}

#[tokio::test]
async fn operand_triggers_keep_non_path_values_out_of_file_completion() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zzprobe.txt"), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());

    for prefix in [
        "pytest -k ",
        "git commit -m ",
        "sudo git commit --message=",
        "rg ",
        "rg -n ",
        "rg -g ",
        "rg --regexp=",
        "rg -e ",
        "rg -- ",
        "rg -H ",
        "grep --color=auto ",
        "grep --color ",
        "grep -H ",
        "rg --ignore-file=list ",
        "grep -m 1 ",
        "rg -m2 ",
        "grep -o ",
        "rg -o ",
        "grep ",
        "grep -n ",
        "grep -e ",
        "grep -c ",
        "grep -in ",
        "rg -g --files ",
        "rg > --files ",
        "rg -e foo -e ",
        "rg -g -f ",
        "rg 2> -f ",
        "grep > -f ",
        "rg --hidden -n ",
        "rg -g -n ",
        "rg > -n ",
        "git switch ",
        "git branch -m ",
        "git branch -C ",
        "git branch -c ",
        "git clone -c core.filemode=false repo ",
        "fg ",
        "unset ",
        "unalias ",
        "env -u ",
        "git commit -C ",
        "git commit -c ",
        "git branch --contains ",
        "git restore --source=",
        "git switch -C ",
        "git switch -c ",
    ] {
        let input = format!("{prefix}zzprobe");
        repl.input.reset(input.clone());
        repl.refresh_inline_suggestion(false);
        assert!(
            repl.input.completion.is_none(),
            "{input}: {:?}",
            repl.input.completion
        );
        repl.handle_key_event(&KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .await
            .unwrap();
        assert_eq!(repl.input.as_str(), input);
        assert_eq!(repl.input.cursor(), input.chars().count());
    }
}

#[tokio::test]
async fn operand_triggers_complete_paths_after_search_patterns() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zzprobe.txt"), "").unwrap();
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .variable_state
        .alias
        .insert("findtext".into(), "rg -ie日本".into());
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());

    for prefix in [
        "rg word ",
        "rg -n word ",
        "rg -e word ",
        "rg -ie日本 ",
        "rg -f ",
        "rg --file=",
        "rg --file=list ",
        "rg --files ",
        "rg --regexp=word -- ",
        "rg -if",
        "grep -n word ",
        "grep -e -- ",
        "grep -e -n ",
        "grep -f list ",
        "grep -- -e ",
        "sudo rg -e 2>out word ",
        "findtext ",
        "rg > ",
        "pytest -k expr ",
    ] {
        for key in [KeyCode::Tab, KeyCode::Right] {
            let input = format!("{prefix}zzprobe");
            repl.input.reset(input.clone());
            repl.refresh_inline_suggestion(false);
            repl.handle_key_event(&KeyEvent::new(key, KeyModifiers::NONE))
                .await
                .unwrap();
            assert_eq!(
                repl.input.as_str(),
                format!("{input}.txt"),
                "{key:?}, {input}"
            );
        }
    }
}

#[tokio::test]
async fn completion_respects_declared_values_and_command_position() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempfile::tempdir().unwrap();
    let cwd = fixture.path();
    let bin = cwd.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(cwd.join("zzunique.txt"), "").unwrap();
    std::fs::write(cwd.join("valid-only.py"), "").unwrap();
    std::fs::write(cwd.join("-probe.txt"), "").unwrap();
    for executable in [bin.join("zzlookup-ok"), cwd.join("zzrun-ok")] {
        std::fs::write(&executable, "").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut shell = fixture_shell();
    {
        let mut environment = shell.environment.write();
        environment.variable_state.paths = vec![bin.display().to_string()];
        environment.set_executable_names(vec!["zzlookup-ok".into()]);
        environment
            .variable_state
            .alias
            .insert("zzalias-ok".into(), "echo".into());
    }
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(cwd);
    for key in [KeyCode::Tab, KeyCode::Right] {
        for (input, expected) in [
            ("rg --color ans", "rg --color ansi"),
            ("grep --color=au", "grep --color=auto"),
            ("rg --color=ans", "rg --color=ansi"),
            ("rg --color zzuniq", "rg --color zzuniq"),
            ("head -n zzuniq", "head -n zzuniq"),
            ("python zzuniq", "python zzuniq"),
            (
                r#"python "valid-on"#,
                if key == KeyCode::Tab {
                    r#"python "valid-only.py""#
                } else {
                    r#"python "valid-only.py"#
                },
            ),
            ("cat zzuniq", "cat zzunique.txt"),
            ("cat zzlookup-o", "cat zzlookup-o"),
            ("undocumented-cmd zzlookup-o", "undocumented-cmd zzlookup-o"),
            ("undocumented-cmd zzuniq", "undocumented-cmd zzunique.txt"),
            ("zzlookup-o", "zzlookup-ok"),
            ("zzuniq", "zzuniq"),
            ("echo ok | zzuniq", "echo ok | zzuniq"),
            ("./zzrun-o", "./zzrun-ok"),
            ("./zzuniq", "./zzuniq"),
            ("sudo ./zzrun-o", "sudo ./zzrun-ok"),
            ("sudo ./zzuniq", "sudo ./zzuniq"),
            ("sudo zzlookup-o", "sudo zzlookup-ok"),
            ("sudo zzalias-o", "sudo zzalias-o"),
            (
                "snippet add audit cat zzuniq",
                "snippet add audit cat zzunique.txt",
            ),
            ("zzalias-o", "zzalias-ok"),
            ("chat_tas", "chat_task"),
            ("head -n 1 > zzuniq", "head -n 1 > zzunique.txt"),
        ] {
            repl.input.reset(input.into());
            repl.print_input(&mut Vec::new(), false, true);
            repl.handle_key_event(&KeyEvent::new(key, KeyModifiers::NONE))
                .await
                .unwrap();
            assert_eq!(repl.input.as_str(), expected, "{key:?}, {input}");
            assert_eq!(
                repl.input.cursor(),
                expected.chars().count(),
                "{key:?}, {input}"
            );
        }
    }

    repl.input.reset("echo ok | zzalias-old tail".into());
    repl.input.move_to("echo ok | zzalias-o".chars().count());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "echo ok | zzalias-ok tail");
    repl.input.reset("undocumented-cmd > -pro".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "undocumented-cmd > ./-probe.txt");

    let mut history = crate::history::History::new();
    history
        .write_batch(vec![("zzunique.txt".into(), 1)])
        .unwrap();
    repl.shell.cmd_history = Some(std::sync::Arc::new(parking_lot::Mutex::new(history)));
    repl.input.reset("zzuniq".into());
    repl.print_input(&mut Vec::new(), false, true);
    assert_eq!(repl.inline_suggestion_suffix(), Some("ue.txt"));
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "zzuniq");
}

#[tokio::test]
async fn automatic_completion_respects_input_regions_and_history_context() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let fixture = tempfile::tempdir().unwrap();
    std::fs::write(fixture.path().join("zzunique.txt"), "").unwrap();
    std::fs::write(fixture.path().join("space name.txt"), "").unwrap();
    let mut shell = fixture_shell();
    let mut history = crate::history::History::new();
    history
        .write_batch(vec![
            ("echo ok # sample more".into(), 1),
            ("state-probe argument".into(), 2),
            ("echo ok 2>&1".into(), 4),
            ("echo \"sample file one\" next".into(), 3),
            ("echo ${MISSING:-backup} tail".into(), 5),
            ("echo ${MISSING:-$(echo backup)} nested".into(), 6),
        ])
        .unwrap();
    shell.cmd_history = Some(std::sync::Arc::new(parking_lot::Mutex::new(history)));
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(fixture.path());
    for (prefix, input, modifiers, expected) in [
        (
            "",
            "! describe zzuniq",
            KeyModifiers::NONE,
            "! describe zzuniq",
        ),
        (
            "",
            "!& describe zzuniq",
            KeyModifiers::NONE,
            "!& describe zzuniq",
        ),
        (
            "",
            "?? describe zzuniq",
            KeyModifiers::NONE,
            "?? describe zzuniq",
        ),
        (
            "",
            "echo ok |? describe zzuniq",
            KeyModifiers::NONE,
            "echo ok |? describe zzuniq",
        ),
        (
            "",
            "echo ok |! describe zzuniq",
            KeyModifiers::NONE,
            "echo ok |! describe zzuniq",
        ),
        (
            "",
            "echo ok # sample",
            KeyModifiers::NONE,
            "echo ok # sample",
        ),
        ("", "echo ok 2>&", KeyModifiers::NONE, "echo ok 2>&"),
        (
            "",
            "echo ${MISSING:-backup",
            KeyModifiers::NONE,
            "echo ${MISSING:-backup",
        ),
        (
            "",
            "echo ${MISSING:-backup}",
            KeyModifiers::NONE,
            "echo ${MISSING:-backup} tail",
        ),
        (
            "",
            "echo ${MISSING:-$(echo backup)}",
            KeyModifiers::NONE,
            "echo ${MISSING:-$(echo backup)} nested",
        ),
        ("", "echo mcp-cle", KeyModifiers::NONE, "echo mcp-cle"),
        ("", "(mcp-cle", KeyModifiers::NONE, "(mcp-clear"),
        (
            "",
            "echo \"??\" zzuniq",
            KeyModifiers::NONE,
            "echo \"??\" zzunique.txt",
        ),
        ("git \\\n", "sta", KeyModifiers::NONE, "stash"),
        ("", "cat spa", KeyModifiers::CONTROL, r"cat space\ name.txt"),
        (
            "",
            "echo \"sample",
            KeyModifiers::CONTROL,
            "echo \"sample file one\" ",
        ),
    ] {
        repl.state.multiline_buffer = prefix.into();
        repl.input.reset(input.into());
        repl.print_input(&mut Vec::new(), false, true);
        repl.handle_key_event(&KeyEvent::new(KeyCode::Right, modifiers))
            .await
            .unwrap();
        assert_eq!(repl.input.as_str(), expected, "{prefix:?}, {input}");
        assert_eq!(repl.state.multiline_buffer, prefix);
    }
}

#[tokio::test]
async fn tab_edits_only_the_active_command_substitution_word() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("$(rg --context-local"), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());

    let hook_calls = Rc::new(RefCell::new(0));
    let calls = Rc::clone(&hook_calls);
    let hook = Value::NativeClosure(Rc::new(RefCell::new(move |_, _| {
        *calls.borrow_mut() += 1;
        Ok(Value::NIL)
    })));
    repl.shell.lisp_engine.borrow().env.borrow_mut().define(
        "*completion-hooks*".into(),
        Value::List([hook].into_iter().collect()),
    );

    for (prefix, marked, expected) in [
        ("", "cat $(rg --context-§)", "cat $(rg --context-separator)"),
        (
            "",
            "cat \"$(rg --context-§)\"",
            "cat \"$(rg --context-separator)\"",
        ),
        (
            "",
            "echo 界$(echo | rg --context-§)後",
            "echo 界$(echo | rg --context-separator)後",
        ),
        (
            "",
            "echo $(echo $(sudo rg --context-§))",
            "echo $(echo $(sudo rg --context-separator))",
        ),
        ("", "cat $(rg --context-§", "cat $(rg --context-separator"),
        ("cat $(rg \\\n", "--context-§)", "--context-separator)"),
        ("", "cat $(rg --context-)§", "cat $(rg --context-)"),
        ("", "cat '$(rg --context-§", "cat '$(rg --context-local'"),
        (
            "",
            r"cat \$\(rg\ --context-§",
            r"cat \$\(rg\ --context-local",
        ),
    ] {
        repl.state.multiline_buffer = prefix.into();
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let original = marked.replace('§', "");
        repl.input.reset(original.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected, "{marked}");
        assert_eq!(repl.state.multiline_buffer, prefix);
        if expected != original {
            assert!(repl.input.undo());
            assert_eq!(repl.input.as_str(), original);
            assert_eq!(repl.input.cursor(), cursor);
        }
    }
    assert_eq!(
        *hook_calls.borrow(),
        2,
        "only the literal cases use the outer hook"
    );
}

#[tokio::test]
async fn tab_protects_dash_prefixed_legacy_directories() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("-zzdir-only")).unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    repl.input.reset("-zzdir".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "./-zzdir-only");
}

#[tokio::test]
async fn right_arrow_can_extend_an_exact_completion_match() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("zzfile"), "").unwrap();
    std::fs::write(dir.path().join("zzfile-long"), "").unwrap();
    std::fs::write(dir.path().join("zzfile\n"), "").unwrap();
    std::fs::write(dir.path().join("zzquoted-\\"), "").unwrap();
    std::fs::write(dir.path().join("zzquoted-long"), "").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    {
        let mut env = repl.shell.environment.write();
        env.set_executable_names(vec![
            "zzprobe".into(),
            "zzprobe\n".into(),
            "zzprobe-long".into(),
        ]);
    }
    for (input, suffix) in [
        ("cat zzfile", "-long"),
        ("cat 'zzquoted", "-long"),
        ("(mcp-cle", "ar"),
        ("rg --context", "-separator"),
        ("zzprobe", "-long"),
    ] {
        repl.input.reset(input.into());
        repl.print_input(&mut Vec::new(), false, true);
        assert_eq!(repl.inline_suggestion_suffix(), Some(suffix), "{input}");
        repl.handle_key_event(&KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
            .await
            .unwrap();
        assert_eq!(repl.input.as_str(), format!("{input}{suffix}"));
    }
}

#[tokio::test]
async fn scoped_path_tab_and_right_arrow_use_the_current_command_path() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let mut shell = fixture_shell();
    for (directory, name) in [("localbin", "zzonly-local"), ("globalbin", "zzonly-global")] {
        let bin = dir.path().join(directory);
        std::fs::create_dir(&bin).unwrap();
        let executable = bin.join(name);
        std::fs::write(&executable, "").unwrap();
        std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    {
        let mut environment = shell.environment.write();
        environment.variable_state.paths = vec![dir.path().join("globalbin").display().to_string()];
        environment.set_executable_names(vec!["zzonly-global".into()]);
    }
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    let runtime = repl.completion_ui.integrated_completion.runtime();

    for key in [KeyCode::Tab, KeyCode::Right] {
        for (input, expected) in [
            ("zzonly-", "zzonly-global"),
            ("PATH=./localbin zzonly-", "PATH=./localbin zzonly-local"),
            ("zzonly-", "zzonly-global"),
        ] {
            let mut refresh = runtime.subscribe_refresh();
            repl.input.reset(input.into());
            repl.print_input(&mut Vec::new(), false, true);
            if input.starts_with("PATH=") && repl.inline_suggestion_suffix().is_none() {
                tokio::time::timeout(std::time::Duration::from_secs(2), refresh.changed())
                    .await
                    .unwrap()
                    .unwrap();
                repl.print_input(&mut Vec::new(), false, true);
            }
            repl.handle_key_event(&KeyEvent::new(key, KeyModifiers::NONE))
                .await
                .unwrap();
            assert_eq!(repl.input.as_str(), expected, "{key:?}, {input}");
        }
    }
}

#[tokio::test]
async fn scoped_path_skips_alias_shadowed_executables_but_quoted_tab_can_select_them() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("zztool");
    std::fs::write(&executable, "").unwrap();
    std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .variable_state
        .alias
        .insert("zztool".into(), "cd .".into());
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    let runtime = repl.completion_ui.integrated_completion.runtime();
    let mut refresh = runtime.subscribe_refresh();
    repl.input.reset("PATH=. zzto".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), refresh.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(repl.input.as_str(), "PATH=. zzto");
    repl.print_input(&mut Vec::new(), false, true);
    assert_eq!(repl.inline_suggestion_suffix(), None);
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "PATH=. zzto");
    for alias in ["$CMD", "nopty cd ."] {
        {
            let mut env = repl.shell.environment.write();
            env.set_shell_var("CMD".into(), "cd".into());
            env.variable_state
                .alias
                .insert("zztool".into(), alias.into());
        }
        repl.input.reset("PATH=. zzto".into());
        repl.print_input(&mut Vec::new(), false, true);
        assert_eq!(repl.inline_suggestion_suffix(), None, "{alias}");
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), "PATH=. zzto", "{alias}");
    }
    for (token, expected) in [
        ("'zzto'", "'zztool'"),
        (r"\zzto", r#""zztool""#),
        (r#""zz"to"#, r#""zztool""#),
    ] {
        repl.input.reset(format!("PATH=. {token}"));
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), format!("PATH=. {expected}"));
    }
}

#[tokio::test]
async fn unresolved_path_inserts_an_explicit_directory_without_expanding_the_assignment() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("zzcollision/child")).unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for prefix in ["zzcolli", "zzcollision"] {
        let before = format!("PATH=$(touch unexpected) {prefix}");
        repl.input.reset(before.clone());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), "PATH=$(touch unexpected) zzcollision/");
        assert!(!dir.path().join("unexpected").exists());
        assert!(repl.input.undo());
        assert_eq!(repl.input.as_str(), before);
    }
}

#[tokio::test]
async fn scoped_path_uses_explicit_directories_for_shadowing_builtins_and_aliases() {
    let dir = tempfile::tempdir().unwrap();
    for directory in ["zzalias/child", "cd/child", "emptybin"] {
        std::fs::create_dir_all(dir.path().join(directory)).unwrap();
    }
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .variable_state
        .alias
        .insert("zzalias".into(), "cd zzalias".into());
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    let runtime = repl.completion_ui.integrated_completion.runtime();
    let mut refresh = runtime.subscribe_refresh();
    repl.input.reset("PATH=emptybin zzal".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), refresh.changed())
        .await
        .unwrap()
        .unwrap();
    for (prefix, directory) in [("zzal", "zzalias"), ("zzalias", "zzalias"), ("cd", "cd")] {
        repl.input.reset(format!("PATH=emptybin {prefix}"));
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), format!("PATH=emptybin {directory}/"));
    }
}

#[tokio::test]
async fn path_component_tab_preserves_the_remaining_path() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["midpath-only", "parent/界 é-dir"] {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
    }
    std::fs::write(dir.path().join("solefile-only"), "fixture").unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for (marked, expected) in [
        (
            "cat midpa§XX/keep.txt tail",
            "cat midpath-only§/keep.txt tail",
        ),
        (
            "echo ok > solefi§/new-output",
            "echo ok > solefi§/new-output",
        ),
        (
            "cat \"midpa§/keep.txt\" tail",
            "cat \"midpath-only§/keep.txt\" tail",
        ),
        ("cat parent/\"界 é§/file\"", "cat parent/\"界 é-dir§/file\""),
        (
            "rg --ignore-file=midpa§/file",
            "rg --ignore-file=midpath-only§/file",
        ),
        ("python midpa§/a.py", "python midpath-only§/a.py"),
        ("strace ./midpa§/tool", "strace ./midpath-only§/tool"),
        ("sudo midpa§/tool", "sudo midpath-only§/tool"),
        (
            "tar -cf archive.tar midpa§/keep.txt",
            "tar -cf archive.tar midpath-only§/keep.txt",
        ),
        (
            "tar -cf archive.tar solefi§/keep.txt",
            "tar -cf archive.tar solefi§/keep.txt",
        ),
        (
            "git checkout midpa§/keep.txt",
            "git checkout midpath-only§/keep.txt",
        ),
        (
            "git restore midpa§/keep.txt",
            "git restore midpath-only§/keep.txt",
        ),
        ("cat \"midpa\"§/keep.txt", "cat \"midpath-only\"§/keep.txt"),
        ("cat \"midpa§\"/keep.txt", "cat \"midpath-only\"§/keep.txt"),
        ("cat midpath-only§/missing", "cat midpath-only§/missing"),
    ] {
        let before = marked.replace('§', "");
        let cursor = marked.split_once('§').unwrap().0.chars().count();
        repl.input.reset(before.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected.replace('§', ""), "{marked}");
        assert_eq!(
            repl.input.cursor(),
            expected.split_once('§').unwrap().0.chars().count()
        );
        if before != repl.input.as_str() {
            assert!(repl.input.undo());
            assert_eq!(repl.input.as_str(), before);
            assert_eq!(repl.input.cursor(), cursor);
        }
    }
}

#[tokio::test]
async fn parameter_name_trigger_edits_only_the_name_and_never_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("${DSH_PREFIX_literal}"), "").unwrap();
    std::fs::write(dir.path().join("${DSH_MISS_literal}"), "").unwrap();
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .set_shell_var("DSH_PREFIX_VALUE".into(), "value".into());
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for op in [":-", ":=", ":?", ":+", "-", "=", "?", "+"] {
        let left = "echo \"界:${DSH_PREFIX";
        let original = format!("{left}OLD{op}backup}}\" tail");
        repl.input.reset(original.clone());
        repl.input.move_to(left.chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(
            repl.input.as_str(),
            format!("{left}_VALUE{op}backup}}\" tail")
        );
        assert_eq!(repl.input.cursor(), format!("{left}_VALUE").chars().count());
    }
    for (marked, expected) in [
        (
            "echo ${DSH_PREFIX§:-$(date)}",
            "echo ${DSH_PREFIX_VALUE:-$(date)}",
        ),
        ("echo ${DSH_MISS§:-backup}", "echo ${DSH_MISS:-backup}"),
        ("echo ${DSH_PREFIX:§-backup}", "echo ${DSH_PREFIX:-backup}"),
        ("echo ${DSH_PREFIX:-§backup}", "echo ${DSH_PREFIX:-backup}"),
        (
            "echo '${DSH_PREFIX§:-backup}'",
            "echo '${DSH_PREFIX_literal}'",
        ),
    ] {
        repl.input.reset(marked.replace('§', ""));
        repl.input
            .move_to(marked.split_once('§').unwrap().0.chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected, "{marked}");
    }
}

#[tokio::test]
async fn parameter_name_trigger_uses_editable_line_without_running_hooks() {
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .set_shell_var("DSH_PROBE_VALUE".into(), "value".into());
    let mut repl = Repl::new(&mut shell);
    let calls = Rc::new(RefCell::new(0));
    let observed = Rc::clone(&calls);
    let hook = Value::NativeClosure(Rc::new(RefCell::new(move |_, _| {
        *observed.borrow_mut() += 1;
        Ok(Value::NIL)
    })));
    repl.shell.lisp_engine.borrow().env.borrow_mut().define(
        "*completion-hooks*".into(),
        Value::List([hook].into_iter().collect()),
    );
    for (prefix, marked, expected) in [
        (
            "echo $\\\n",
            "{DSH_PROBE§:-fallback}",
            "{DSH_PROBE_VALUE:-fallback}",
        ),
        (
            "echo ${\\\n",
            "DSH_PROBE§:-fallback}",
            "DSH_PROBE_VALUE:-fallback}",
        ),
        ("echo ${DSH_\\\n", "PROBE§:-fallback}", "PROBE:-fallback}"),
        (
            "",
            "echo ${DSH_PROBE§:\\\n-fallback}",
            "echo ${DSH_PROBE_VALUE:\\\n-fallback}",
        ),
        (
            "",
            "echo ${DSH_PROBE:\\\n§-fallback}",
            "echo ${DSH_PROBE:\\\n-fallback}",
        ),
    ] {
        repl.state.multiline_buffer = prefix.into();
        repl.input.reset(marked.replace('§', ""));
        repl.input
            .move_to(marked.split_once('§').unwrap().0.chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected, "{prefix:?} {marked:?}");
        assert_eq!(*calls.borrow(), 0);
    }
}

#[tokio::test]
async fn command_alias_bypass_preserves_the_execution_target_on_session_path() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("zztool");
    std::fs::write(&executable, "").unwrap();
    std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut shell = fixture_shell();
    {
        let mut env = shell.environment.write();
        env.variable_state.paths = vec![dir.path().display().to_string()];
        env.variable_state
            .alias
            .insert("zztool".into(), "echo ALIAS".into());
    }
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for (token, expected) in [
        (r"\zzto", "zztool"),
        ("\"zz\"to", "zztool"),
        ("'zzto'", "zztool"),
        ("zzto", "echo ALIAS"),
    ] {
        repl.input.reset(token.into());
        handle_trigger_completion(&mut repl).await.unwrap();
        let resolved =
            crate::parser::rewrite_aliases(repl.input.as_str(), repl.shell.environment.clone())
                .unwrap();
        assert_eq!(
            crate::completion::shell_path::decode_literal_word(&resolved),
            expected,
            "{token}"
        );
    }
}

#[tokio::test]
async fn assignment_command_candidate_filters_builtins_before_tab_and_ghost_selection() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for key in [KeyCode::Tab, KeyCode::Right] {
        for (input, expected) in [
            ("push", "pushd"),
            ("FLAG=1 push", "FLAG=1 push"),
            ("echo ok | FLAG=1 push", "echo ok | FLAG=1 push"),
            ("push", "pushd"),
        ] {
            repl.input.reset(input.into());
            repl.print_input(&mut Vec::new(), false, true);
            repl.handle_key_event(&KeyEvent::new(key, KeyModifiers::NONE))
                .await
                .unwrap();
            assert_eq!(repl.input.as_str(), expected, "{input} {key:?}");
        }
    }
    for name in ["pushd", "pushd-extra"] {
        let path = dir.path().join(name);
        std::fs::write(&path, "").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    {
        let mut env = repl.shell.environment.write();
        env.variable_state.paths = vec![dir.path().display().to_string()];
        env.set_executable_names(vec!["pushd".into(), "pushd-extra".into()]);
    }
    for key in [KeyCode::Tab, KeyCode::Right] {
        repl.input.reset("FLAG=1 push".into());
        repl.print_input(&mut Vec::new(), false, true);
        repl.handle_key_event(&KeyEvent::new(key, KeyModifiers::NONE))
            .await
            .unwrap();
        assert_eq!(repl.input.as_str(), "FLAG=1 pushd-extra", "{key:?}");
    }
}

#[tokio::test]
async fn abbr_tab_and_ghost_respect_the_active_operand() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("locdisk"), "").unwrap();
    let mut shell = fixture_shell();
    {
        let mut env = shell.environment.write();
        env.variable_state
            .abbreviations
            .insert("locglobal".into(), "global".into());
        env.variable_state
            .abbreviations
            .insert("-sample".into(), "sample".into());
        env.variable_state
            .abbreviations
            .insert("--command=literal".into(), "literal".into());
        env.variable_state
            .command_abbreviations
            .entry("git".into())
            .or_default()
            .insert("locgit".into(), "checkout".into());
    }
    let mut history = crate::history::History::new();
    history
        .write_batch(vec![
            ("abbr --show local-stale".into(), 1),
            ("abbr -e --command git locdeleted".into(), 2),
            ("abbr -a shortcut echo historical".into(), 3),
        ])
        .unwrap();
    shell.cmd_history = Some(std::sync::Arc::new(parking_lot::Mutex::new(history)));
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    let calls = Rc::new(RefCell::new(0));
    let hook_calls = Rc::clone(&calls);
    let hook = Value::NativeClosure(Rc::new(RefCell::new(move |_, _| {
        *hook_calls.borrow_mut() += 1;
        Ok(Value::NIL)
    })));
    repl.shell.lisp_engine.borrow().env.borrow_mut().define(
        "*completion-hooks*".into(),
        Value::List([hook].into_iter().collect()),
    );
    for line in [
        "abbr -e --command missing loc",
        "abbr -e --command git locd",
        "abbr -e locd",
        "abbr --show loc",
        "abbr --help loc",
        "abbr locglobal loc",
    ] {
        repl.input.reset(line.into());
        repl.refresh_inline_suggestion(false);
        assert!(repl.input.completion.is_none(), "{line}");
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), line);
        assert_eq!(repl.input.cursor(), line.chars().count());
    }
    assert_eq!(*calls.borrow(), 0);
    for (line, expected) in [
        ("abbr -sam", "abbr -sample"),
        ("abbr -e --command=lit", r"abbr -e --command\=literal"),
        ("abbr locg", "abbr locglobal"),
        (
            "abbr -e 2> log --command git loc",
            "abbr -e 2> log --command git locgit",
        ),
        ("abbr --show > locd", "abbr --show > locdisk"),
        (
            "abbr -a shortcut echo --command locd",
            "abbr -a shortcut echo --command locdisk",
        ),
    ] {
        repl.input.reset(line.into());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected, "{line}");
    }
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    repl.input.reset("abbr -a shortcut echo histori".into());
    repl.refresh_inline_suggestion(false);
    repl.handle_key_event(&KeyEvent::new(KeyCode::Right, KeyModifiers::NONE))
        .await
        .unwrap();
    assert_eq!(repl.input.as_str(), "abbr -a shortcut echo historical");
}

#[tokio::test]
async fn tab_closes_quoted_files_and_keeps_quoted_directories_open() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("only file"), "").unwrap();
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .set_shell_var("HOME".into(), dir.path().display().to_string());
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for (line, expected) in [
        ("cat 'only", "cat 'only file'"),
        ("cat \"only", "cat \"only file\""),
        ("cat 'nes", "cat 'nested/"),
        (r#"cat ~/"only"#, r#"cat ~/"only file""#),
        ("rg --ignore-file='only", "rg --ignore-file='only file'"),
    ] {
        repl.input.reset(line.into());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected, "{line}");
        assert_eq!(repl.input.cursor(), expected.chars().count());
        assert!(repl.input.undo());
        assert_eq!(repl.input.as_str(), line);
    }
}

#[tokio::test]
async fn tab_completes_local_paths_inside_command_substitutions() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("onlyfile"), "").unwrap();
    std::fs::create_dir(dir.path().join("nested")).unwrap();
    std::fs::write(dir.path().join("nested/kept"), "").unwrap();
    std::fs::write(dir.path().join("nested/scoped"), "").unwrap();
    std::fs::write(dir.path().join("${MISSING:-sentinel}"), "").unwrap();
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .variable_state
        .abbreviations
        .insert("--command=literal".into(), "literal".into());
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    repl.terminal_ui.prompt.write().set_current(dir.path());
    for (marked, expected) in [
        ("echo 日$(cat only§)後", "echo 日$(cat onlyfile§)後"),
        (
            "echo \"$(echo $(cat ./only§))\"",
            "echo \"$(echo $(cat ./onlyfile§))\"",
        ),
        ("echo $(cat < only§)", "echo $(cat < onlyfile§)"),
        ("echo $(cd nes§", "echo $(cd nested§"),
        (
            "echo $(cat nes§XX/kept) tail",
            "echo $(cat nested§/kept) tail",
        ),
        (
            "echo $(git -C missing --vers§)",
            "echo $(git -C missing --version§)",
        ),
        (
            "echo $(git -C nested status > only§)",
            "echo $(git -C nested status > onlyfile§)",
        ),
        (
            "echo $(cat ${MISSING:-sent§inel})",
            "echo $(cat ${MISSING:-sent§inel})",
        ),
        (
            "echo $(cat only§$SUFFIX) tail",
            "echo $(cat only§$SUFFIX) tail",
        ),
        ("echo $(cat only§*) tail", "echo $(cat only§*) tail"),
        (r#"echo $(cat "only§) tail"#, r#"echo $(cat "only§) tail"#),
        (
            "echo $(abbr -e --command=lit§)",
            r"echo $(abbr -e --command\=literal§)",
        ),
        (
            r#"echo $(cat "only§)literal" tail)"#,
            r#"echo $(cat "onlyfile"§ tail)"#,
        ),
        ("echo $(cat 2>&§1)", "echo $(cat 2>&§1)"),
        ("echo <(cat only§)", "echo <(cat only§)"),
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let original = marked.replace('§', "");
        repl.input.reset(original.clone());
        repl.input.move_to(cursor);
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected.replace('§', ""), "{marked}");
        assert_eq!(
            repl.input.cursor(),
            expected[..expected.find('§').unwrap()].chars().count(),
            "{marked}"
        );
        if marked != expected {
            assert!(repl.input.undo());
            assert_eq!(repl.input.as_str(), original);
            assert_eq!(repl.input.cursor(), cursor);
        }
    }
}

#[tokio::test]
async fn structured_columns_replace_only_the_current_column() {
    for (prefix, marked, expected) in [
        (
            "",
            "ps aux |: where cpu > 5 | sort -cp§",
            "ps aux |: where cpu > 5 | sort -cpu",
        ),
        (
            "",
            "ls -l |: select name size | sort -si§",
            "ls -l |: select name size | sort -size",
        ),
        (
            "ps aux |:\n",
            "  where command contains '日本|語' | sort -cp§誤| select pid",
            "  where command contains '日本|語' | sort -cpu| select pid",
        ),
        (
            "",
            "ps aux |: head | where cp§old > 1 | tail",
            "ps aux |: head | where cpu > 1 | tail",
        ),
        (
            "",
            "ps aux |: rename cpu usage | sort -usa§",
            "ps aux |: rename cpu usage | sort -usage",
        ),
        (
            "ps aux |:\n",
            "  RENAME CPU Usage | distinct usage | SORT -USA§",
            "  RENAME CPU Usage | distinct usage | SORT -Usage",
        ),
        (
            "",
            "ps aux |: rename cp§ usage",
            "ps aux |: rename cpu usage",
        ),
        ("", "ps aux |: distinct cp§", "ps aux |: distinct cpu"),
        ("", "ps aux |: group-by cp§", "ps aux |: group-by cpu"),
        ("", "ps aux |: count-by cp§", "ps aux |: count-by cpu"),
        ("", "ps aux |: where cp§", "ps aux |: where cpu"),
        ("", "ls -l |: sort -si§", "ls -l |: sort -size"),
        ("", "ls -l |: select name si§", "ls -l |: select name size"),
        (
            "",
            "ls -l '日本 |: 語' |: select si§誤 name",
            "ls -l '日本 |: 語' |: select size name",
        ),
        (
            "ps aux |:\n",
            "  where cp§old >= 5 | select pid",
            "  where cpu >= 5 | select pid",
        ),
        (
            "ls -l \"日\n",
            "本 語\" |: sort -si§wrong",
            "本 語\" |: sort -size",
        ),
    ] {
        let mut shell = fixture_shell();
        let mut repl = Repl::new(&mut shell);
        repl.state.multiline_buffer = prefix.into();
        let before = marked.replace('§', "");
        repl.input.reset(before.clone());
        repl.input
            .move_to(marked.split_once('§').unwrap().0.chars().count());
        handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), expected);
        assert_eq!(repl.state.multiline_buffer, prefix);
        assert!(repl.input.undo());
        assert_eq!(repl.input.as_str(), before);
    }
}

#[tokio::test]
async fn structured_columns_never_fall_back() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    for before in [
        "ps -ef |: where cp",
        "echo |: select ",
        "ps aux |: where pid > cp",
        "ps aux |: select pid | sort cp",
        "ps aux |: select pid user | sort c",
        "ps aux |: select cpu cpu | sort cp",
        "ps aux |: select pid | select cpu | sort cp",
        "ps aux |: where cpu > | sort cp",
        "ps aux |: rename cpu usage | select cp",
        "ps aux |: rename cpu PID | sort p",
        "ps aux |: rename cpu pid | sort p",
        "ps aux |: rename cpu | sort cp",
        "ps aux |: rename cpu us",
        "ps aux |: rename cpu Count | group-by Count | sort c",
        "ps aux |: distinct missing | select cp",
        "ps aux |: group-by user | sort cp",
        "ps aux |: count-by user | count | select c",
        "docker ps |: distinct name | select na",
        "ps aux |: from-json | sort cp",
        "ps aux |: from-csv | select pi",
        "ps aux |: from-jsonl | where us",
        "ps aux |: unknown | sort cp",
        "ps aux |: head | | sort cp",
        "ps aux |: tail | where pid > cp",
        "docker ps |: head | select na",
        "ls -l $dir |: head | sort -si",
        "ps aux |: where pid > 0 |: select cp",
        "ps aux |: select 'cp",
        "ps aux |: (select cp",
        "ps aux |: select # cp",
        "echo x | ps aux |: select cp",
        "ls -l $dir |: select si",
        "docker ps |: select na",
        "ps aux |: select zzz",
    ] {
        repl.input.reset(before.into());
        let result = handle_trigger_completion(&mut repl).await.unwrap();
        assert!(
            matches!(result, Some(ReplControlFlow::Continue)),
            "{before}"
        );
        assert_eq!(repl.input.as_str(), before);
    }
}

#[tokio::test]
async fn structured_columns_show_types_and_cancel_without_editing() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    let input = "ps aux |: select command cpu | where c";
    repl.input.reset(input.into());
    let cursor = repl.input.cursor();
    let Some(columns::Request::Columns { items, range, .. }) =
        columns::request(input, cursor, 0, &repl)
    else {
        panic!("expected column menu")
    };
    assert!(items.len() > 1);
    assert!(
        items
            .iter()
            .any(|item| item.get_display_name() == "cpu"
                && item.get_description() == Some("percent"))
    );
    let result = apply_selection(
        &mut repl,
        input,
        cursor,
        completion::CompletionSelection::Cancelled,
        move |text| (range, text),
    );
    assert!(matches!(result, Some(ReplControlFlow::Continue)));
    assert_eq!(repl.input.as_str(), input);
    assert_eq!(repl.input.cursor(), cursor);
}

#[tokio::test]
async fn structured_columns_preserve_projection_order_and_types() {
    let mut shell = fixture_shell();
    let repl = Repl::new(&mut shell);
    let input = "ps aux |: select command cpu | sort -cpu | head 3 | tail | select ";
    let Some(columns::Request::Columns { items, .. }) =
        columns::request(input, input.chars().count(), 0, &repl)
    else {
        panic!("expected projected columns")
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].get_display_name(), "command");
    assert_eq!(items[1].get_display_name(), "cpu");
    assert_eq!(items[1].get_description(), Some("percent"));
}

#[tokio::test]
async fn structured_columns_choose_renamed_sort_key_without_losing_dash() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    let input = "ps aux |: rename cpu usage | sort -us";
    repl.input.reset(input.into());
    let Some(columns::Request::Columns { items, range, .. }) =
        columns::request(input, input.len(), 0, &repl)
    else {
        panic!("missing sort candidates")
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].get_display_name(), "user");
    assert_eq!(items[1].get_display_name(), "usage");
    assert_eq!(items[1].get_description(), Some("percent"));
    apply_selection(
        &mut repl,
        input,
        input.len(),
        completion::CompletionSelection::Selected(items[1].get_display_name().to_string()),
        move |text| (range, text),
    );
    assert_eq!(
        repl.input.as_str(),
        "ps aux |: rename cpu usage | sort -usage"
    );
}

#[tokio::test]
async fn structured_columns_follow_grouping_and_renaming() {
    let mut shell = fixture_shell();
    let repl = Repl::new(&mut shell);
    for stage in ["group-by", "count-by"] {
        let input = format!("ps aux |: rename CPU count | distinct pid | {stage} COUNT | select ");
        let Some(columns::Request::Columns { items, .. }) =
            columns::request(&input, input.len(), 0, &repl)
        else {
            panic!("missing columns for {stage}")
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].get_display_name(), "count");
        assert_eq!(items[0].get_description(), Some("percent"));
        assert_eq!(items[1].get_display_name(), "count_");
        assert_eq!(items[1].get_description(), Some("int"));
    }
}

#[tokio::test]
async fn structured_columns_suppress_aliases_in_later_stages() {
    let mut shell = fixture_shell();
    shell
        .environment
        .write()
        .variable_state
        .alias
        .insert("ps".into(), "echo".into());
    let repl = Repl::new(&mut shell);
    let input = "ps aux |: head | sort -cp";
    assert!(matches!(
        columns::request(input, input.len(), 0, &repl),
        Some(columns::Request::Suppressed)
    ));
}

#[tokio::test]
async fn accuracy_tab_waits_for_confirmation_on_a_single_weak_option() {
    let mut shell = fixture_shell();
    let mut repl = Repl::new(&mut shell);
    repl.completion_ui
        .integrated_completion
        .initialize_command_completion()
        .unwrap();
    for input in ["git log --on", "cargo bld"] {
        repl.input.reset(input.into());
        let flow = handle_trigger_completion(&mut repl).await.unwrap();
        assert!(
            matches!(flow, Some(ReplControlFlow::RunInteractive(_))),
            "{input}"
        );
        assert_eq!(repl.input.as_str(), input);
    }
    repl.input.reset("git --vers".into());
    handle_trigger_completion(&mut repl).await.unwrap();
    assert_eq!(repl.input.as_str(), "git --version");
}
