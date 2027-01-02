use super::*;
use crate::completion::generator::CompletionGenerator;
use crate::completion::parser::CompletionContext;

fn engine() -> IntegratedCompletionEngine {
    let env = Environment::new_synthetic();
    env.write().variable_state.paths.clear();
    let e = IntegratedCompletionEngine::new(env);
    for json in [
        include_str!("../../../../completions/go.json"),
        include_str!("../../../../completions/git.json"),
        include_str!("../../../../completions/sudo.json"),
        include_str!("../../../../completions/env.json"),
    ] {
        e.command_completion
            .lock()
            .add_command(serde_json::from_str(json).unwrap());
    }
    e
}
fn parsed(e: &IntegratedCompletionEngine, marked: &str) -> Arc<ParsedCommandLine> {
    let cursor = marked[..marked.find('§').unwrap()].chars().count();
    e.convert_to_parsed_command_line(&marked.replace('§', ""), cursor)
}

#[tokio::test]
async fn short_flag_clusters_offer_valid_extensions_and_track_used_flags() {
    let e = engine();
    for json in [
        include_str!("../../../../completions/ls.json"),
        include_str!("../../../../completions/grep.json"),
        include_str!("../../../../completions/curl.json"),
        include_str!("../../../../completions/fd.json"),
        include_str!("../../../../completions/rg.json"),
        include_str!("../../../../completions/sort.json"),
        include_str!("../../../../completions/cut.json"),
        include_str!("../../../../completions/uniq.json"),
        include_str!("../../../../completions/tar.json"),
        include_str!("../../../../completions/nohup.json"),
    ] {
        e.command_completion
            .lock()
            .add_command(serde_json::from_str(json).unwrap());
    }
    let cwd = tempfile::tempdir().unwrap();
    for (marked, expected, excluded, replaced) in [
        ("ls -la§", "-lah", "-laa", "-la"),
        ("ls -R§", "-Rh", "-RX", "-R"),
        ("cut -f1 -s§", "-sd", "-sz", "-s"),
        ("uniq --group -i§", "-if", "-ii", "-i"),
        ("uniq --all-repeated -i§", "-if", "-ii", "-i"),
        ("uniq --group=pre§", "prepend", "separate", "pre"),
        ("uniq --group=pnd§", "prepend", "both", "pnd"),
        ("ls --color=au§", "auto", "--color", "au"),
        ("sudo grep -in§ tail", "-inf", "-ini", "-in"),
        ("curl -s§", "-sL", "-ss", "-s"),
        ("grep -in --§", "--recursive", "--line-number", "--"),
        ("grep -infvv --§", "--invert-match", "--line-number", "--"),
        ("grep -e -in --§", "--line-number", "--", "--"),
        (
            "grep --include >out -in --line-n§",
            "--line-number",
            "--include",
            "--line-n",
        ),
        (
            "rg --sort mo§dified -e word",
            "modified",
            "created",
            "modified",
        ),
        ("rg --sortr=pa§th", "path", "modified", "path"),
        (
            "rg --generate=complete-f§",
            "complete-fish",
            "man",
            "complete-f",
        ),
        ("rg --iglob --sort --so§", "--sort", "--iglob", "--so"),
        ("rg -u§", "-uu", "-u-", "-u"),
        ("rg -g'*.rs' --gl§", "--glob", "--ignore-case", "--gl"),
        ("sort -k2 -n§", "-nk", "-nn", "-n"),
        ("tar -Cdir -v§", "-vC", "-v-", "-v"),
        ("nohup grep -in§", "-inw", "-ini", "-in"),
        ("fd -Hca§", "auto", "-Hcai", "a"),
        ("ls --sort=ext§", "extension", "--sort", "ext"),
        ("go build -v§", "-v", "-va", "-v"),
    ] {
        let input = marked.replace('§', "");
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let result = e.complete(&input, cursor, cwd.path(), 256, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{marked}: {result:?}"
        );
        assert!(
            !result.candidates.iter().any(|c| c.text == excluded),
            "{marked}: {result:?}"
        );
        let range = result.replacement_range.unwrap();
        assert_eq!(
            slice_chars(&input, range.start, range.end),
            replaced,
            "{marked}"
        );
    }
}

#[tokio::test]
async fn rg_command_options_complete_only_executable_paths() {
    use std::os::unix::fs::PermissionsExt;
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/rg.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    let tool = cwd.path().join("zzprobe-tool");
    std::fs::write(&tool, "").unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(cwd.path().join("zzprobe-data"), "").unwrap();
    for input in ["rg --pre=./zzprobe", "rg --hostname-bin ./zzprobe"] {
        let result = e.complete(input, input.len(), cwd.path(), 30, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "./zzprobe-tool"),
            "{input}: {result:?}"
        );
        assert!(
            !result
                .candidates
                .iter()
                .any(|c| c.text.ends_with("zzprobe-data")),
            "{input}"
        );
    }
}

#[tokio::test]
async fn option_terminators_belong_to_argv_only_when_not_consumed_as_values() {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/grep.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    for (marked, offers_option) in [
        ("grep -e -- --line-n§", true),
        ("grep -ve '--' --line-n§umber file", true),
        ("grep -e -\"-\" --line-n§", true),
        ("grep > -- --line-n§", true),
        ("sudo grep -e >out -- --line-n§", true),
        ("grep -e -- -- --line-n§", false),
        ("grep > -- '--' --line-n§", false),
    ] {
        let input = marked.replace('§', "");
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let result = e.complete(&input, cursor, cwd.path(), 50, None).await;
        assert_eq!(
            result.candidates.iter().any(|c| c.text == "--line-number"),
            offers_option,
            "{marked}: {result:?}"
        );
    }
    let inline = parsed(&e, "grep -e -- --custom=val§ue");
    assert!(
        matches!(inline.completion_context, CompletionContext::OptionValue { ref option_name, .. } if option_name == "--custom")
    );
    assert_eq!(inline.current_token, "val");

    for input in [
        "git commit -m -- --amend --am",
        "git commit -m msg --amend --am",
    ] {
        let parsed = e.convert_to_parsed_command_line(input, input.len());
        assert!(
            parsed.specified_options.iter().any(|opt| opt == "--amend"),
            "{input}: {parsed:?}"
        );
        let result = e.complete(input, input.len(), cwd.path(), 50, None).await;
        assert!(
            !result.candidates.iter().any(|c| c.text == "--amend"),
            "{input}: {result:?}"
        );
    }
}

#[tokio::test]
async fn rustup_options_follow_the_selected_subcommand() {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/rustup.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    for (input, option, offered) in [
        ("rustup target add --toolc", "--toolchain", true),
        ("rustup target remove --toolc", "--toolchain", true),
        ("rustup target list --inst", "--installed", true),
        ("rustup component list --inst", "--installed", true),
        ("rustup component add --tar", "--target", true),
        ("rustup component remove --tar", "--target", true),
        ("rustup component list --tar", "--target", false),
        ("rustup target --toolc", "--toolchain", false),
        ("rustup --qu", "--quiet", true),
        ("rustup --ver", "--version", true),
        ("rustup component list --qu", "--quiet", true),
        ("rustup --quiet component list --qu", "--quiet", true),
        ("rustup -q component list --qu", "--quiet", true),
        ("rustup -v show active-toolchain --verb", "--verbose", true),
        ("rustup show -v active-toolchain --verb", "--verbose", true),
        (
            "rustup --quiet component list --quiet --qu",
            "--quiet",
            false,
        ),
        ("rustup component add --qu", "--quiet", false),
        ("rustup -q component add --ver", "--version", false),
        ("rustup show home --verb", "--verbose", false),
        ("rustup show active-toolchain --verb", "--verbose", true),
        ("rustup component add --he", "--help", true),
    ] {
        let result = e.complete(input, input.len(), cwd.path(), 50, None).await;
        assert_eq!(
            result.candidates.iter().any(|c| c.text == option),
            offered,
            "{input}: {result:?}"
        );
    }
    for (marked, option, offered) in [
        ("rustup --qu§ component list --quiet", "--quiet", true),
        (
            "rustup show --ver§ active-toolchain --verbose",
            "--verbose",
            true,
        ),
        ("rustup component list --qu§ --quiet", "--quiet", false),
    ] {
        let input = marked.replace('§', "");
        let cursor = marked.find('§').unwrap();
        let result = e.complete(&input, cursor, cwd.path(), 50, None).await;
        assert_eq!(
            result.candidates.iter().any(|c| c.text == option),
            offered,
            "{marked}: {result:?}"
        );
    }
}

#[tokio::test]
async fn git_lfs_migrate_flags_follow_all_three_modes() {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/git-lfs.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    for sub in ["info", "import", "export"] {
        for option in ["--everything", "--include-ref", "--exclude-ref"] {
            let input = format!("git-lfs migrate {sub} {}", &option[..option.len() - 2]);
            let result = e.complete(&input, input.len(), cwd.path(), 50, None).await;
            assert!(
                result.candidates.iter().any(|c| c.text == option),
                "{input}: {result:?}"
            );
        }
    }
}

#[tokio::test]
async fn root_option_values_work_before_a_subcommand() {
    let e = engine();
    e.command_completion.lock().add_command(serde_json::from_str(r#"{
        "command":"pick",
        "global_options":[{"long":"--mode","inherit":false,"takes_value":true,"value_type":{"type":"Choice","data":["alpha"]}}],
        "subcommands":[{"name":"run","aliases":["go"],"options":[{"long":"--local"},
            {"long":"--format","takes_value":true,"value_type":{"type":"Choice","data":["json"]}}]}]
    }"#).unwrap());
    let cwd = tempfile::tempdir().unwrap();
    for (input, candidate, offered) in [
        ("pick --mode=a", "alpha", true),
        ("pick --mode a", "alpha", true),
        ("pick --mode alpha run --lo", "--local", true),
        ("pick --mode -- run --lo", "--local", true),
        ("pick --mode -- run --local --lo", "--local", false),
        ("pick --mode -- run --format j", "json", true),
        ("pick --mode -- run --format=j", "json", true),
        ("pick go --format j", "json", true),
        ("pick --mode -- go --format j", "json", true),
        ("pick run --mo", "--mode", false),
        ("pick run --mode=a", "alpha", false),
    ] {
        let result = e.complete(input, input.len(), cwd.path(), 50, None).await;
        assert_eq!(
            result.candidates.iter().any(|c| c.text == candidate),
            offered,
            "{input}: {result:?}"
        );
    }
}

#[tokio::test]
async fn required_file_values_can_start_with_a_dash() {
    let e = engine();
    for json in [
        include_str!("../../../../completions/grep.json"),
        include_str!("../../../../completions/tar.json"),
        include_str!("../../../../completions/curl.json"),
    ] {
        e.command_completion
            .lock()
            .add_command(serde_json::from_str(json).unwrap());
    }
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("-input"), "").unwrap();
    for (input, option) in [
        ("grep -f -i", "-f"),
        ("tar -xvf -i", "-f"),
        ("curl -o >log -i", "-o"),
    ] {
        let parsed = e.convert_to_parsed_command_line(input, input.len());
        assert!(
            matches!(&parsed.completion_context, CompletionContext::OptionValue {option_name, ..} if option_name == option),
            "{input}: {parsed:?}"
        );
        let result = e.complete(input, input.len(), cwd.path(), 80, None).await;
        assert!(
            result
                .candidates
                .iter()
                .any(|c| c.text.trim_start_matches("./") == "-input"),
            "{input}: {result:?}"
        );
        assert!(
            !result
                .candidates
                .iter()
                .any(|c| c.candidate_type == CandidateType::ShortOption),
            "{input}: {result:?}"
        );
    }
}

#[tokio::test]
async fn declared_single_dash_names_complete_the_whole_option() {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/ffmpeg.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    for (marked, expected, replaced) in [
        ("go build -r§", "-race", "-r"),
        ("ffmpeg -v§", "-version", "-v"),
        ("ffmpeg -ver§sion -y", "-version", "-version"),
        ("ffmpeg -c:§", "-c:v", "-c:"),
        ("ffmpeg -vn§", "-vn", "-vn"),
        ("sudo ffmpeg -logl§", "-loglevel", "-logl"),
        ("ffmpeg -loglevel wa§", "warning", "wa"),
        ("go test -r§", "-run", "-r"),
    ] {
        let input = marked.replace('§', "");
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let result = e.complete(&input, cursor, cwd.path(), 100, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{marked}: {result:?}"
        );
        let range = result.replacement_range.unwrap();
        assert_eq!(
            slice_chars(&input, range.start, range.end),
            replaced,
            "{marked}"
        );
    }
}

#[tokio::test]
async fn declared_short_flags_keep_the_archive_value_and_following_operand_distinct() {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/tar.json")).unwrap(),
    );
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("sample.tar"), "").unwrap();
    for (marked, completed) in [
        ("tar -xvfsa§mple", "tar -xvfsample.tar"),
        ("sudo tar -xvf sa§mple", "sudo tar -xvf sample.tar"),
        ("tar -xvf >log sa§", "tar -xvf >log sample.tar"),
        ("echo 日 && tar -xfsa§", "echo 日 && tar -xfsample.tar"),
    ] {
        let p = parsed(&e, marked);
        assert!(
            matches!(e.dynamic_provider_target(&p).completion_context,
            CompletionContext::OptionValue { ref option_name, .. } if option_name == "-f"),
            "{marked}: {p:?}"
        );
        let input = marked.replace('§', "");
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let result = e.complete(&input, cursor, cwd.path(), 100, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "sample.tar"),
            "{marked}: {result:?}"
        );
        let range = result.replacement_range.unwrap();
        assert_eq!(
            replace_char_range(&input, range.start, range.end, "sample.tar"),
            completed
        );
    }
    for marked in [
        "tar -xvf sample.tar me§mber",
        "tar -xvfsample.tar me§mber",
        "tar -xv me§mber",
    ] {
        let p = parsed(&e, marked);
        assert!(
            matches!(
                p.completion_context,
                CompletionContext::Argument { arg_index: 0, .. }
            ),
            "{marked}: {p:?}"
        );
    }
}

#[tokio::test]
async fn declared_valueless_flag_leaves_wrapped_command_name_completable() {
    use std::os::unix::fs::PermissionsExt;
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/nohup.json")).unwrap(),
    );
    let bin = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let executable = bin.path().join("probe-tool");
    std::fs::write(&executable, "").unwrap();
    std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    e.environment.write().variable_state.paths = vec![bin.path().display().to_string()];
    for marked in [
        "sudo -n probe-§",
        "sudo -u root -n probe-§tool tail",
        "nohup probe-§",
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let input = marked.replace('§', "");
        let result = e.complete(&input, cursor, cwd.path(), 100, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "probe-tool"),
            "{marked}: {result:?}"
        );
    }
    let inline = parsed(&e, "sudo --custom=probe-§");
    assert!(matches!(
        inline.completion_context,
        CompletionContext::OptionValue { .. }
    ));
}

#[tokio::test]
async fn cache_does_not_cross_subcommand_boundary() {
    let e = engine();
    let cwd = tempfile::tempdir().unwrap();
    e.complete("go ", 3, cwd.path(), 50, None).await;
    let result = e.complete("go mod v", 8, cwd.path(), 50, None).await;
    let texts: Vec<_> = result.candidates.iter().map(|c| c.text.as_str()).collect();
    assert!(
        texts.contains(&"vendor") && texts.contains(&"verify"),
        "{texts:?}"
    );
    assert!(
        !texts.contains(&"version") && !texts.contains(&"vet"),
        "{texts:?}"
    );
}
#[test]
fn cursor_role_ignores_suffix_tokens() {
    let e = engine();
    for marked in [
        "git che§ckout branch",
        "git checkout§ branch",
        "git§ checkout branch",
        "git remote a§dd origin",
        "git che§ckout checkout",
    ] {
        let p = parsed(&e, marked);
        let db = e.command_completion.lock();
        let candidates = CompletionGenerator::new(&db)
            .generate_candidates(&p)
            .unwrap();
        let expected = if marked.starts_with("git§") {
            "git"
        } else if marked.contains("remote") {
            "add"
        } else {
            "checkout"
        };
        assert!(
            candidates.iter().any(|c| c.text == expected),
            "{marked}: {p:?} {candidates:?}"
        );
    }
}

fn choices(e: &IntegratedCompletionEngine) {
    e.command_completion.lock().add_command(serde_json::from_value(serde_json::json!({
        "command":"pick", "subcommands":[{"name":"other"}],
        "global_options":[{"long":"--mode","takes_value":true,"value_type":{"type":"Choice","data":["alpha","beta"]}}],
        "arguments":[{"name":"first","type":{"type":"Choice","data":["hello world","hello","界éalpha"]}},{"name":"second","type":{"type":"Choice","data":["second-only"]}}]
    })).unwrap());
}
#[test]
fn literal_query_keeps_raw_source_and_matches_words() {
    let e = engine();
    choices(&e);
    for (marked, expected) in [
        ("pick \"he§llo\" tail", "hello"),
        ("pick 'he§llo' tail", "hello"),
        (r"pick hello\ §world tail", "hello world"),
        ("pick he\"l\"§lo tail", "hello"),
        ("pick \"界é§alpha\" tail", "界éalpha"),
        ("pick --mode \"al§pha\" tail", "alpha"),
        ("pick --mode 'al§pha' tail", "alpha"),
    ] {
        let p = parsed(&e, marked);
        let raw = p.current_token.clone();
        let db = e.command_completion.lock();
        let result = CompletionGenerator::new(&db)
            .generate_candidates(&p)
            .unwrap();
        assert!(
            result.iter().any(|c| c.text == expected),
            "{marked}: {p:?} {result:?}"
        );
        assert_eq!(p.current_token, raw);
    }
}

#[test]
fn redirect_and_end_options_keep_argument_positions() {
    let e = engine();
    choices(&e);
    {
        let mut db = e.command_completion.lock();
        let mut def = db.get_command("pick").unwrap().clone();
        def.subcommands.clear();
        db.add_command(def);
    }
    for (marked, index) in [
        ("pick 2>&1 §", 0),
        ("pick first 2>&1 §", 1),
        ("pick -- > out §", 0),
        ("pick > out §", 0),
        ("pick -- --mode=§", 0),
        ("pick -- --mode §", 1),
    ] {
        let p = parsed(&e, marked);
        assert!(
            matches!(p.completion_context, CompletionContext::Argument{arg_index,..} if arg_index==index),
            "{marked}: {p:?}"
        );
    }
    let p = parsed(&e, "pick > §");
    assert!(
        matches!(
            p.completion_context,
            CompletionContext::Argument {
                arg_type: Some(ArgumentType::File { .. }),
                ..
            }
        ),
        "{p:?}"
    );
}
#[test]
fn wrappers_keep_command_identity_and_cursor() {
    let e = engine();
    for marked in [
        "sudo -n git che§ckout",
        "sudo -u root git che§ckout branch",
        "env KEY=value git che§ckout",
        "env -u KEY KEY=value git che§ckout branch",
    ] {
        let p = parsed(&e, marked);
        let target = e.dynamic_provider_target(&p);
        assert_eq!(target.command, "git", "{marked}: {p:?} -> {target:?}");
        assert_eq!(target.current_token, "che");
        assert_eq!(target.completion_context, CompletionContext::SubCommand);
        let db = e.command_completion.lock();
        let result = CompletionGenerator::new(&db)
            .generate_candidates(&p)
            .unwrap();
        assert!(
            result.iter().any(|c| c.text == "checkout"),
            "{marked}: {result:?}"
        );
    }
}

#[test]
fn concatenated_quotes_insert_one_complete_literal_word() {
    use crate::completion::{display::Candidate, shell_path::format_candidates_for_token};
    use crate::parser::{Rule, ShellParser};
    use pest::Parser;
    use skim::SkimItem;
    for raw in [r#""he"llo"#, "'he'llo", r#"he"l"lo"#, r#""he"'llo'"#] {
        let candidates =
            format_candidates_for_token(vec![Candidate::Basic("hello world".into())], Some(raw));
        let inserted = candidates[0].output().to_string();
        let pair = ShellParser::parse(Rule::span, &inserted)
            .unwrap()
            .next()
            .unwrap();
        assert_eq!(pair.as_span().end(), inserted.len(), "{raw}: {inserted}");
        assert_eq!(
            crate::parser::get_string(pair).as_deref(),
            Some("hello world")
        );
    }
}

fn job_engine() -> IntegratedCompletionEngine {
    let e = engine();
    e.command_completion.lock().add_command(
        serde_json::from_str(include_str!("../../../../completions/bg.json")).unwrap(),
    );
    e.set_shell_jobs(vec![(1, "fixture-job".into(), "Stopped".into())]);
    e
}

#[tokio::test]
async fn descriptor_targets_and_operator_interiors_are_suppressed() {
    let e = job_engine();
    let cwd = tempfile::tempdir().unwrap();
    for marked in [
        "bg 2>&12345§",
        "bg 2>&§1",
        "bg 2<&0§",
        "unknown 2>&1§",
        "echo 日 && bg 2>&1§; echo next",
        "bg 2>§&1",
        "bg >§>out",
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let input = marked.replace('§', "");
        let result = e.complete(&input, cursor, cwd.path(), 20, None).await;
        assert!(
            matches!(result.disposition, CompletionDisposition::Suppressed),
            "{marked}: {result:?}"
        );
        assert!(token_range_at_cursor(&input, cursor).is_none(), "{marked}");
        let p = parsed(&e, marked);
        let db = e.command_completion.lock();
        assert!(
            CompletionGenerator::new(&db)
                .generate_candidates(&p)
                .unwrap()
                .is_empty(),
            "suppressed generator: {marked}"
        );
        drop(db);
        assert!(
            e.ghost_completion(&input, cursor, cwd.path(), None)
                .is_none()
        );
    }
    for input in ["bg '2>&1'", r"bg 2\>\&1"] {
        let result = e
            .complete(input, input.chars().count(), cwd.path(), 20, None)
            .await;
        assert!(
            matches!(result.disposition, CompletionDisposition::Allowed),
            "literal operator: {input}: {result:?}"
        );
    }
    let input = "bg 2>&1 ";
    assert!(
        e.complete(input, input.len(), cwd.path(), 20, None)
            .await
            .candidates
            .iter()
            .any(|c| c.text == "%1")
    );
}

#[test]
fn redirect_boundary_belongs_to_target_not_operator() {
    let e = job_engine();
    for marked in [
        "bg >§out tail",
        "bg >>§out tail",
        "echo 日 && bg >§out; echo next",
        "bg >§ out",
        "bg >§",
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let input = marked.replace('§', "");
        let p = parsed(&e, marked);
        assert_eq!(p.current_token, "", "{marked}: {p:?}");
        assert!(
            matches!(
                p.completion_context,
                CompletionContext::Argument {
                    arg_type: Some(ArgumentType::File { .. }),
                    ..
                }
            ),
            "{marked}: {p:?}"
        );
        let range = token_range_at_cursor(&input, cursor).unwrap();
        assert_eq!(range.start, cursor, "{marked}");
        assert_eq!(
            slice_chars(&input, range.start, range.end),
            if marked.contains("§out") { "out" } else { "" },
            "{marked}"
        );
    }
}

#[tokio::test]
async fn job_queries_decode_source_without_spawning_providers() {
    let e = job_engine();
    let cwd = tempfile::tempdir().unwrap();
    for marked in [
        "bg \"%§\"",
        "bg '%§'",
        r"bg \%§",
        "echo 日 && bg \"%§x\" tail",
        "bg %\"\"§",
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let input = marked.replace('§', "");
        let result = e.complete(&input, cursor, cwd.path(), 20, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "%1"),
            "{marked}: {result:?}"
        );
    }
    for (input, expected) in [("bg \"%", "bg \"%+"), ("bg '%", "bg '%+")] {
        assert_eq!(
            e.ghost_completion(input, input.chars().count(), cwd.path(), None)
                .as_deref(),
            Some(expected)
        );
    }
    assert!(!e.dynamic.has_pending_refresh());
}

#[tokio::test]
async fn cached_dynamic_queries_follow_cursor_and_ghost() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let git = dir.path().join("git");
    std::fs::write(&git, "#!/bin/sh\nprintf 'feature/main\\nmain\\n'\n").unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = Environment::new_synthetic();
    env.write().variable_state.paths = vec![dir.path().to_string_lossy().into_owned()];
    let mut e = IntegratedCompletionEngine::new(env);
    e.initialize_command_completion().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    e.set_notifier(tx);
    let warm = "git restore -s fe";
    loop {
        let result = e.complete(warm, warm.len(), dir.path(), 30, None).await;
        if result.candidates.iter().any(|c| c.text == "feature/main") {
            break;
        }
        tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .unwrap()
            .unwrap();
    }
    for marked in [
        "git restore -s \"fe§ature/other\" tail",
        "git restore -s 'fe§ature/other' tail",
        "git restore --source=\"fe§ature/other\" tail",
        "echo 日 && sudo -n git restore -s \"fe§ature/other\" tail",
        "git restore -s f\"\"e§ature/other tail",
    ] {
        let cursor = marked[..marked.find('§').unwrap()].chars().count();
        let input = marked.replace('§', "");
        let result = e.complete(&input, cursor, dir.path(), 30, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == "feature/main"),
            "{marked}: {result:?}"
        );
        let range = result.replacement_range.unwrap();
        assert!(slice_chars(&input, range.start, range.end).contains("ature/other"));
    }
    let generation = e.dynamic.refresh_generation();
    let input = "git restore -s \"fe";
    assert_eq!(
        e.ghost_completion(input, input.len(), dir.path(), None)
            .as_deref(),
        Some("git restore -s \"feature/main")
    );
    assert_eq!(
        e.dynamic.refresh_generation(),
        generation,
        "ghost must not schedule subprocess work"
    );
}
