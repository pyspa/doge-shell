use super::*;
// Synthetic environment and embedded definitions: never execute user completers.
fn cursor_engine() -> IntegratedCompletionEngine {
    let environment = Environment::new_synthetic();
    environment.write().variable_state.paths.clear();
    let engine = IntegratedCompletionEngine::new(environment);
    for data in [
        include_str!("../../../../completions/git.json"),
        include_str!("../../../../completions/bg.json"),
        include_str!("../../../../completions/sudo.json"),
    ] {
        engine
            .command_completion
            .lock()
            .add_command(serde_json::from_str(data).unwrap());
    }
    engine.set_shell_jobs(vec![(1, "synthetic-job".into(), "Stopped".into())]);
    engine
}

#[tokio::test]
async fn cursor_dynamic_separator_regression() {
    let engine = cursor_engine();
    let cwd = tempfile::tempdir().unwrap();
    let single = "bg %";
    let baseline = engine
        .complete(single, single.chars().count(), cwd.path(), 20, None)
        .await;
    assert!(
        baseline.candidates.iter().any(|c| c.text == "%1"),
        "control: {baseline:?}"
    );
    let compound = "echo ok && bg %";
    let result = engine
        .complete(compound, compound.chars().count(), cwd.path(), 20, None)
        .await;
    assert!(
        result.candidates.iter().any(|c| c.text == "%1"),
        "separator loses shell.job provider: {result:?}"
    );
}

#[test]
fn cursor_unicode_regression() {
    let input = "git checkout あい later";
    let cursor = "git checkout あ".chars().count();
    let engine = cursor_engine();
    let parsed = engine.convert_to_parsed_command_line(input, cursor);
    assert_eq!(parsed.current_token, "あ");
}

#[tokio::test]
async fn previous_output_pipe_completes_the_downstream_command() {
    let engine = cursor_engine();
    let cwd = tempfile::tempdir().unwrap();
    for (marked, expected) in [
        ("| git che§ck && echo 界", "| git checkout && echo 界"),
        (" \t|git che§", " \t|git checkout"),
        ("\n | git che§", "\n | git checkout"),
        (" \\\n|\\\ngit che§", " \\\n|\\\ngit checkout"),
        ("| cat | git che§", "| cat | git checkout"),
    ] {
        let (input, cursor, _) = at(&engine, marked);
        let result = engine.complete(&input, cursor, cwd.path(), 20, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "checkout"),
            "{marked}: {result:?}"
        );
        let range = result.replacement_range.unwrap();
        assert_eq!(
            replace_char_range(&input, range.start, range.end, "checkout"),
            expected
        );
        if cursor == input.chars().count() {
            assert_eq!(
                engine
                    .ghost_completion(&input, cursor, cwd.path(), None)
                    .as_deref(),
                Some(expected)
            );
        }
    }
    for marked in [
        "§| git",
        "|| git che§",
        "\\\n|| git che§",
        "\\\n|\\\n| git che§",
        "|\\§\n git",
        "|\\\n| git che§",
        "|> git che§",
        "|& git che§",
        "| | git che§",
        "echo; | git che§",
        "# note\n| git che§",
    ] {
        let (input, cursor, _) = at(&engine, marked);
        assert!(token_range_at_cursor(&input, cursor).is_none(), "{marked}");
    }
}

#[test]
fn cursor_wrapper_middle_regression() {
    let engine = cursor_engine();
    let marked = "sudo git checkout ma§ster later";
    let pos = marked.find('§').unwrap();
    let input = marked.replace('§', "");
    let parsed = engine.convert_to_parsed_command_line(&input, pos);
    let target = engine.dynamic_provider_target(&parsed);
    assert_eq!(target.command, "git");
    assert_eq!(target.current_token, "ma");
}

#[tokio::test]
async fn cursor_movement_does_not_reuse_other_token_candidates() {
    let engine = cursor_engine();
    let definition = r#"{"command":"probe","arguments":[{"name":"value","multiple":true,"type":{"type":"Choice","data":["aaaa","bbbb"]}}]}"#;
    engine
        .command_completion
        .lock()
        .add_command(serde_json::from_str(definition).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let input = "probe aa bb";
    let first = engine
        .complete(input, "probe aa".len(), dir.path(), 50, None)
        .await;
    assert!(
        first.candidates.iter().any(|c| c.text == "aaaa"),
        "control: {first:?}"
    );
    let second = engine
        .complete(input, input.len(), dir.path(), 50, None)
        .await;
    println!("first={first:?}, second={second:?}");
    assert!(
        second.candidates.iter().any(|c| c.text == "bbbb"),
        "cursor movement reused the prior token's candidates: {second:?}"
    );
}

fn at(
    engine: &IntegratedCompletionEngine,
    marked: &str,
) -> (String, usize, Arc<ParsedCommandLine>) {
    let byte = marked.find('§').unwrap();
    let cursor = marked[..byte].chars().count();
    let input = marked.replace('§', "");
    let parsed = engine.convert_to_parsed_command_line(&input, cursor);
    (input, cursor, parsed)
}

#[tokio::test]
async fn separator_matrix_keeps_providers_ranges_and_neighbors_together() {
    let engine = cursor_engine();
    let dir = tempfile::tempdir().unwrap();
    for separator in ["&&", "||", "|", ";", "\n", "\r\n", "&"] {
        for padding in ["", " ", "\t"] {
            for (left, right) in [
                ("echo ok", ""),
                ("echo 日本語🙂", " && echo later --different"),
            ] {
                let marked = format!("{left}{padding}{separator}{padding}bg %§x{right}");
                let (input, cursor, parsed) = at(&engine, &marked);
                assert_eq!(parsed.command, "bg", "{marked:?}");
                assert_eq!(parsed.current_token, "%");
                assert_eq!(parsed.raw_args, ["%"]);
                let result = engine.complete(&input, cursor, dir.path(), 30, None).await;
                assert!(
                    result.candidates.iter().any(|c| c.text == "%1"),
                    "{marked}: {result:?}"
                );
                let range = result.replacement_range.unwrap();
                let replaced = replace_char_range(&input, range.start, range.end, "%1");
                assert_eq!(
                    replaced,
                    format!("{left}{padding}{separator}{padding}bg %1{right}")
                );
                assert!(top_cache_empty(&engine, &input, dir.path()));
            }
        }
        let (input, cursor, parsed) =
            at(&engine, &format!("bg %§{separator}echo later --different"));
        assert_eq!(parsed.command, "bg");
        assert!(
            !parsed
                .specified_options
                .contains(&"--different".to_string())
        );
        assert!(
            engine
                .complete(&input, cursor, dir.path(), 30, None)
                .await
                .candidates
                .iter()
                .any(|c| c.text == "%1")
        );
    }
}

fn top_cache_empty(engine: &IntegratedCompletionEngine, input: &str, cwd: &Path) -> bool {
    engine
        .cache
        .lookup_scoped(engine.current_cache_scope(cwd, 30), input)
        .is_none()
}

#[test]
fn literal_and_opaque_syntax_never_selects_inner_commands() {
    let engine = cursor_engine();
    for prefix in [
        r#"echo 'a && b'"#,
        r#"echo "a || b""#,
        r"echo a\&\&b",
        r"echo 'a\'&&b'",
        "echo ${X:-a&&b}",
        "echo $((1|2))",
        "echo $(git status)",
        "echo <(git status)",
        "echo (git status)",
        "echo a\u{a0}b",
        "echo ok\\\n tail",
    ] {
        let (_, _, parsed) = at(&engine, &format!("{prefix} && git checkout ma§"));
        assert_eq!(parsed.command, "git", "{prefix}");
        assert!(
            matches!(engine.argument_type_for_completion_context(&parsed), Some(ArgumentType::Dynamic { provider, .. }) if provider == "git.checkout_target")
        );
    }
    for marked in [
        "echo 'a && b§",
        "echo \"a || b§",
        r"echo a\&\&b§",
        "echo $(git sta§tus)",
    ] {
        let (_, _, parsed) = at(&engine, marked);
        assert_eq!(parsed.command, "echo");
    }
}

#[tokio::test]
async fn suppressed_regions_do_not_reach_any_candidate_source() {
    let engine = cursor_engine();
    let dir = tempfile::tempdir().unwrap();
    for marked in [
        "bg % &§& bg %",
        "bg % |§| bg %",
        "echo # bg %§",
        "echo |: select bg %§",
        "echo |>§",
        "echo |& bg %§",
        "echo &&& bg %§",
        "echo ||| bg %§",
    ] {
        let (input, cursor, _) = at(&engine, marked);
        let result = engine.complete(&input, cursor, dir.path(), 20, None).await;
        assert!(result.candidates.is_empty(), "{marked}");
        assert!(result.replacement_range.is_none());
        assert!(
            engine
                .ghost_completion(&input, cursor, dir.path(), None)
                .is_none()
        );
    }
}

#[test]
fn command_gaps_and_command_prefixes_have_character_ranges() {
    let engine = cursor_engine();
    for marked in [
        "echo &&§",
        "echo &&  §",
        "echo &&§git status",
        "echo &&  §git status",
        "echo && gi§t status",
    ] {
        let (input, cursor, parsed) = at(&engine, marked);
        assert_eq!(
            parsed.completion_context,
            parser::CompletionContext::Command,
            "{marked}"
        );
        assert_eq!(
            parsed.current_token,
            if marked.contains("gi§") { "gi" } else { "" }
        );
        let range = completion_replacement_range(&input, cursor, &parsed).unwrap();
        assert_eq!(
            slice_chars(&input, range.start, range.end),
            if input.ends_with("git status") {
                "git"
            } else {
                ""
            }
        );
    }
}

#[test]
fn unicode_bytes_combining_marks_and_duplicate_tokens_keep_identity() {
    let engine = cursor_engine();
    for marked in [
        "echo 日🙂 && git checkout あ§い later",
        "git checkout e\u{301}§x later",
        "sudo git checkout ma§ster ma",
        "sudo -u git git checkout ma§ster ma",
        "sudo sudo git checkout ma§ster ma",
    ] {
        let (_, _, parsed) = at(&engine, marked);
        let target = engine.dynamic_provider_target(&parsed);
        let expected = if marked.contains('あ') {
            "あ"
        } else if marked.contains('\u{301}') {
            "e\u{301}"
        } else {
            "ma"
        };
        assert_eq!(target.current_token, expected, "{marked}");
        assert!(
            matches!(
                target.completion_context,
                parser::CompletionContext::Argument { arg_index: 0, .. }
            ),
            "{marked}: {target:?}"
        );
    }
    let input = "git checkout あい";
    for byte in [14, 15, 16, 17, 18, usize::MAX] {
        let parsed = CommandLineParser::new().parse(input, byte);
        assert!(
            input.is_char_boundary(crate::completion::command_segment::floor_byte(input, byte))
        );
        assert_eq!(parsed.command, "git");
    }
    for marked in ["git checkout ma§ ma", "git checkout ma ma§"] {
        let (_, _, parsed) = at(&engine, marked);
        let expected = usize::from(marked.ends_with('§'));
        assert!(
            matches!(parsed.completion_context, parser::CompletionContext::Argument { arg_index, .. } if arg_index == expected),
            "{marked}: {parsed:?}"
        );
    }
}

#[test]
fn ghost_after_separator_uses_safe_cached_only_candidates() {
    let engine = cursor_engine();
    let dir = tempfile::tempdir().unwrap();
    let input = "echo ok && git che";
    assert_eq!(
        engine
            .ghost_completion(input, input.chars().count(), dir.path(), None)
            .as_deref(),
        Some("echo ok && git checkout")
    );
    assert!(!engine.dynamic.has_pending_refresh());
}

#[test]
fn option_value_ranges_preserve_prefix_and_unicode_neighbors() {
    let engine = cursor_engine();
    let definition = r#"{"command":"probe","global_options":[{"long":"--value","short":"-v","takes_value":true,"value_type":{"type":"Choice","data":["alpha","beta"]}}]}"#;
    // Use the same serialized shape as real options, through the public loader types.
    let mut value: serde_json::Value = serde_json::from_str(definition).unwrap();
    value["global_options"][0]["takes_value"] = serde_json::json!(true);
    engine
        .command_completion
        .lock()
        .add_command(serde_json::from_value(value).unwrap());
    for (marked, expected) in [
        ("echo 日 && probe --value=a§lpha && echo end", "alpha"),
        ("echo 日 && probe -va§lpha && echo end", "alpha"),
    ] {
        let (input, cursor, parsed) = at(&engine, marked);
        assert!(
            matches!(
                parsed.completion_context,
                parser::CompletionContext::OptionValue { .. }
            ),
            "{parsed:?}"
        );
        let range = completion_replacement_range(&input, cursor, &parsed).unwrap();
        assert_eq!(slice_chars(&input, range.start, range.end), expected);
    }
}

#[test]
fn script_templates_receive_only_active_command_arguments() {
    use crate::completion::generators::script::ScriptGenerator;
    let engine = cursor_engine();
    engine.command_completion.lock().add_command(
        serde_json::from_str(r#"{"command":"probe","arguments":[{"name":"value"}]}"#).unwrap(),
    );
    let (_, _, parsed) = at(&engine, "echo before && probe token§ && echo after");
    let candidates = ScriptGenerator::default()
        .generate_script_candidates(
            r#"printf '%s:%s:%s\n' "$CURRENT_TOKEN" "$COMMAND" "$ARG_0""#,
            &parsed,
        )
        .unwrap();
    assert_eq!(candidates[0].text, "token:probe:token");
}

#[tokio::test]
async fn structured_continuations_and_special_trailing_gaps_stay_suppressed() {
    use crate::parser::{Rule, ShellParser};
    use pest::Parser;
    let engine = cursor_engine();
    let dir = tempfile::tempdir().unwrap();
    let mut escaped_regions = Vec::new();
    for marked in [
        "echo |:\n bg %§",
        "echo |:\r\n bg %§",
        "echo |: # comment\n bg %§",
        "bg % |> §",
        "bg % |: (foo) §",
        "bg % |: (foo) § && bg %",
    ] {
        let (input, cursor, _) = at(&engine, marked);
        let pair = ShellParser::parse(Rule::commands, &input)
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(
            pair.as_span().end(),
            input.len(),
            "must test supported execution syntax: {marked}"
        );
        let result = engine.complete(&input, cursor, dir.path(), 20, None).await;
        if result.replacement_range.is_some()
            || !result.candidates.is_empty()
            || engine
                .ghost_completion(&input, cursor, dir.path(), None)
                .is_some()
        {
            escaped_regions.push(marked);
        }
    }
    assert!(
        escaped_regions.is_empty(),
        "regions escaped suppression: {escaped_regions:?}"
    );
    // A real separator ends the special region and permits the next invocation.
    for marked in [
        "echo |> ; bg %§",
        "echo |: (foo) && bg %§",
        "echo |:\n select pid; bg %§",
    ] {
        let (input, cursor, _) = at(&engine, marked);
        assert!(
            engine
                .complete(&input, cursor, dir.path(), 20, None)
                .await
                .candidates
                .iter()
                .any(|c| c.text == "%1"),
            "{marked}"
        );
    }
}

#[tokio::test]
async fn variable_syntax_validates_names_and_preserves_quote_context() {
    use skim::SkimItem;
    let environment = Environment::new_synthetic();
    {
        let mut env = environment.write();
        env.variable_state.paths.clear();
        for name in ["SAFE_NAME", "SAFE_BAD;echo", "1POSITIONAL", "SAFE_界"] {
            env.variable_state
                .variables
                .insert(name.into(), "value".into());
        }
    }
    let engine = IntegratedCompletionEngine::new(environment);
    for (raw, expected) in [("$SAFE_N", "$SAFE_NAME"), ("\"$SAFE_N\"", "\"$SAFE_NAME\"")] {
        let input = format!("echo {raw}");
        let result = engine
            .complete(
                &input,
                input.chars().count(),
                std::path::Path::new("."),
                50,
                None,
            )
            .await;
        let candidates = engine.to_candidates(result.candidates);
        let formatted =
            crate::completion::shell_path::format_candidates_for_token(candidates, Some(raw));
        assert!(
            formatted
                .iter()
                .any(|candidate| candidate.output() == expected),
            "{raw:?}: {formatted:?}"
        );
    }
    // Single quotes suppress variable syntax; literal filenames are covered
    // by quoted_literal_names_are_not_variable_or_home_references.
    let input = "echo '$SAFE_N'";
    let result = engine
        .complete(input, input.len(), std::path::Path::new("."), 50, None)
        .await;
    assert!(
        result
            .candidates
            .iter()
            .all(|candidate| candidate.candidate_type != CandidateType::VariableReference)
    );
    let names = engine.variable_candidates("", |name| format!("${name}"));
    assert!(names.iter().any(|candidate| candidate.text == "$SAFE_NAME"));
    assert!(
        names
            .iter()
            .all(|candidate| !["$SAFE_BAD;echo", "$1POSITIONAL", "$SAFE_界"]
                .contains(&candidate.text.as_str())),
        "{names:?}"
    );
}

#[test]
fn real_home_file_candidates_preserve_expansion_and_literal_tail() {
    let _guard = crate::test_env_lock();
    use crate::completion::generators::filesystem::FileSystemGenerator;
    use crate::completion::shell_path::format_candidates_for_token;
    use skim::SkimItem;
    let home = std::env::var("HOME").unwrap();
    let fixture = tempfile::tempdir_in(&home).unwrap();
    std::fs::write(fixture.path().join("probe a;*.txt"), "fixture").unwrap();
    let prefix = format!(
        "~/{}/probe",
        fixture.path().file_name().unwrap().to_str().unwrap()
    );
    let candidates = FileSystemGenerator::generate_file_candidates(&prefix).unwrap();
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.text.ends_with("probe a;*.txt"))
        .unwrap();
    // Exercise the actual CompletionCandidate -> engine conversion.
    let engine = IntegratedCompletionEngine::new(crate::environment::Environment::new_synthetic());
    let enhanced = engine.convert_to_enhanced_candidate(candidate.clone());
    let formatted = format_candidates_for_token(vec![enhanced.to_candidate()], Some(&prefix));
    assert!(
        formatted[0].output().starts_with("~/"),
        "{:?}",
        formatted[0]
    );
    assert!(formatted[0].output().ends_with(r"probe\ a\;\*.txt"));
    assert_eq!(formatted[0].get_display_name(), candidate.text);
    assert_eq!(enhanced.candidate_type, CandidateType::HomeFile);
    assert_eq!(
        enhanced.candidate_type.sort_order(),
        CandidateType::File.sort_order()
    );
    assert_eq!(enhanced.candidate_type.icon(), CandidateType::File.icon());
    for literal in [
        format!("'{prefix}'"),
        format!("\"{prefix}\""),
        format!("\\{prefix}"),
    ] {
        let values = FileSystemGenerator::generate_file_candidates(&literal).unwrap();
        assert!(
            values.iter().all(|value| value.text != candidate.text),
            "{literal}: {values:?}"
        );
        assert!(
            // A missing literal directory can be uncached I/O failure or a
            // cached empty listing; neither may offer the HOME-backed value.
            crate::completion::path::path_completion_prefix_for_shell_token(&literal, false, None)
                .ok()
                .flatten()
                .is_none(),
            "literal ghost lookup: {literal}"
        );
    }
    let ghost = crate::completion::shell_path::format_path_for_token(&candidate.text, &prefix);
    assert_eq!(ghost, formatted[0].output());
}

#[tokio::test]
async fn reference_completion_replaces_only_the_name_at_the_cursor() {
    use skim::SkimItem;
    let engine = cursor_engine();
    engine
        .environment
        .write()
        .set_shell_var("DSH_REFERENCE".into(), "value".into());
    let dir = tempfile::tempdir().unwrap();
    for (marked, selected, expected) in [
        (
            "echo $DSH_RE§OLD/src",
            "$DSH_REFERENCE",
            "echo $DSH_REFERENCE/src",
        ),
        (
            "echo \"$DSH_RE§/src\"",
            "$DSH_REFERENCE",
            "echo \"$DSH_REFERENCE/src\"",
        ),
        (
            "echo 界 && echo \"設定:${DSH_RE§}/src\"",
            "${DSH_REFERENCE}",
            "echo 界 && echo \"設定:${DSH_REFERENCE}/src\"",
        ),
        (
            "echo \"${DSH_RE§\"",
            "${DSH_REFERENCE}",
            "echo \"${DSH_REFERENCE}\"",
        ),
        (
            "echo $DSH_\\\nRE§/src",
            "$DSH_REFERENCE",
            "echo $DSH_REFERENCE/src",
        ),
        ("echo ~roo§/src", "~root", "echo ~root/src"),
        (
            "sudo git --config-env=key=$DSH_RE§/src",
            "$DSH_REFERENCE",
            "sudo git --config-env=key=$DSH_REFERENCE/src",
        ),
        (
            "echo \"$DSH_RE\"§",
            "$DSH_REFERENCE",
            "echo \"$DSH_REFERENCE\"",
        ),
    ] {
        let (input, cursor, _) = at(&engine, marked);
        let result = engine.complete(&input, cursor, dir.path(), 30, None).await;
        let candidate = result
            .candidates
            .iter()
            .find(|c| c.text == selected)
            .unwrap_or_else(|| panic!("{marked}: {:?}", result.candidates));
        let range = result.replacement_range.unwrap();
        let formatted = crate::completion::shell_path::format_candidates_for_range(
            vec![candidate.to_candidate()],
            &input,
            range,
        );
        assert_eq!(
            replace_char_range(&input, range.start, range.end, &formatted[0].output()),
            expected,
            "{marked}"
        );
    }
}

#[tokio::test]
async fn reference_completion_requires_an_expandable_shell_fragment() {
    let engine = cursor_engine();
    engine
        .environment
        .write()
        .set_shell_var("DSH_REFERENCE".into(), "value".into());
    let dir = tempfile::tempdir().unwrap();
    for marked in [
        "git '--config-env=$DSH_RE§'",
        "git \"--config-env=~roo§\"",
        r"echo \$DSH_RE§",
        r#"echo "\$DSH_RE§""#,
        "echo $$DSH_RE§",
        "echo $((1+$DSH_RE§))",
        "echo <(echo $DSH_RE§)",
        "echo # $DSH_RE§",
        "echo '${DSH_RE§}'",
        "echo \"$(echo $DSH_RE§)\"",
        "echo ${OTHER:-$DSH_RE§}",
        "echo $DSH_RE/src§",
        "echo $DSH_RE'§",
    ] {
        let (input, cursor, _) = at(&engine, marked);
        let result = engine.complete(&input, cursor, dir.path(), 30, None).await;
        assert!(
            result.candidates.iter().all(|c| !matches!(
                c.candidate_type,
                CandidateType::VariableReference | CandidateType::HomeReference
            )),
            "{marked}: {:?}",
            result.candidates
        );
    }
}

#[test]
fn reference_completion_ghost_extends_the_active_name() {
    let engine = cursor_engine();
    for name in ["DSH_REF", "DSH_REFERENCE"] {
        engine
            .environment
            .write()
            .set_shell_var(name.into(), "value".into());
    }
    let dir = tempfile::tempdir().unwrap();
    for input in [
        "echo $DSH_REF",
        "echo \"設定:$DSH_REF",
        "git --config-env=key=$DSH_REF",
    ] {
        assert_eq!(
            engine.ghost_completion(input, input.chars().count(), dir.path(), None),
            Some(format!("{input}ERENCE")),
            "{input}"
        );
    }
}

#[tokio::test]
async fn ghost_subcommand_matching_does_not_execute_argument_scripts() {
    let engine = cursor_engine();
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("called");
    let script = format!(
        "touch {}; printf 'status-from-script\\n'",
        crate::completion::subprocess::shell_quote(marker.to_str().unwrap())
    );
    let definition = serde_json::from_value(serde_json::json!({
        "command": "audit-ghost",
        "subcommands": [{ "name": "status" }],
        "arguments": [
            { "name": "first", "type": { "type": "Script", "data": script } },
            { "name": "second", "type": { "type": "Script", "data": script } }
        ]
    }))
    .unwrap();
    engine.command_completion.lock().add_command(definition);
    let input = "audit-ghost sta";
    assert_eq!(
        engine.ghost_completion(input, input.len(), dir.path(), None),
        Some("audit-ghost status".into())
    );
    assert!(!marker.exists());

    let tab = engine
        .complete(input, input.len(), dir.path(), 20, None)
        .await;
    assert!(
        tab.candidates
            .iter()
            .any(|c| c.text == "status-from-script"),
        "{:?}",
        tab.candidates
    );
    assert!(marker.exists());
}

#[tokio::test]
async fn completion_accuracy_attached_names_only_offer_long_options() {
    let engine = cursor_engine();
    engine.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/cargo.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    for (name, prefix) in [
        ("--", "--"),
        ("--", "-"),
        ("--features", "-"),
        ("--features", "--"),
    ] {
        let input = format!("cargo build {name}=alpha");
        let start = "cargo build ".len();
        let result = engine
            .complete(&input, start + prefix.len(), cwd.path(), 100, None)
            .await;
        assert!(
            result.candidates.iter().any(|c| c.text == "--features"),
            "{result:?}"
        );
        assert!(
            result.candidates.iter().all(|c| c.text.starts_with("--")),
            "{result:?}"
        );
        assert_eq!(
            result.replacement_range,
            Some(CompletionReplacementRange {
                start,
                end: start + name.len()
            })
        );
    }
}
