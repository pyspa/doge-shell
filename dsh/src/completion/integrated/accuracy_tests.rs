//! End-to-end checks for matching, source merging and ranking before truncation.
use super::*;

#[tokio::test]
async fn accuracy_subcommand_fallback_respects_scope_and_operands() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("bld-doc.txt"), "").unwrap();
    engine
        .environment
        .write()
        .set_shell_var("HOME".into(), dir.path().display().to_string());
    engine
        .environment
        .write()
        .set_shell_var("GIT_CONFIG_GLOBAL".into(), "/dev/null".into());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (input, expected) in [
        ("git ct", "commit"),
        ("git comit", "commit"),
        ("git checkot", "checkout"),
        ("cargo bld", "build"),
        ("docker cmps", "compose"),
        ("kubectl dscrb", "describe"),
        ("npm instll", "install"),
        ("git stash pp", "pop"),
        ("sudo git ct", "commit"),
        ("git -C . ct", "commit"),
    ] {
        let result = settle(&engine, &mut rx, input, dir.path(), expected).await;
        assert!(
            result
                .candidates
                .iter()
                .any(|c| c.text == expected && c.candidate_type == CandidateType::SubCommand),
            "{input}: {result:?}"
        );
        assert!(
            !result.candidates.iter().any(|c| c.candidate_type.is_path()),
            "{input}: {result:?}"
        );
    }
    // The REPL must not offer bld-doc.txt via the filesystem ghost when
    // Tab would offer the build subcommand for this same word.
    assert_eq!(
        engine.generic_completion_at("cargo bld", 9),
        GenericCompletion::SubcommandName
    );
    assert_eq!(
        engine.generic_completion_at("cargo ./bld", 11),
        GenericCompletion::Files
    );
    for input in ["git -C ct", "cargo > bld", "cargo -- bld", "cargo ./bld"] {
        let result = engine
            .complete(input, input.len(), dir.path(), 500, None)
            .await;
        assert!(
            !result
                .candidates
                .iter()
                .any(|c| c.candidate_type == CandidateType::SubCommand),
            "{input}: {result:?}"
        );
    }
}

#[tokio::test]
async fn accuracy_git_revisions_and_paths_share_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(root, &["branch", "RE-feature"]);
    fs::write(root.join("README.md"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for input in ["git diff RE", "git reset RE", "git show RE", "git log RE"] {
        let result = settle(&engine, &mut rx, input, root, "RE-feature").await;
        assert!(
            result.candidates.iter().any(|c| c.text == "README.md"),
            "{input}: {result:?}"
        );
    }
    let input = "git diff ORIG";
    let result = engine.complete(input, input.len(), root, 100, None).await;
    assert!(
        !result.candidates.iter().any(|c| c.text == "ORIG_HEAD"),
        "{result:?}"
    );
}

#[tokio::test]
async fn accuracy_git_path_prefix_beats_fuzzy_revision() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(root, &["update-ref", "ORIG_HEAD", "HEAD"]);
    fs::write(root.join("README.md"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    settle(&engine, &mut rx, "git diff ORIG", root, "ORIG_HEAD").await;
    for input in ["git diff RE", "git reset RE", "git diff -- RE"] {
        let result = engine.complete(input, input.len(), root, 1, None).await;
        assert_eq!(result.candidates[0].text, "README.md", "{input}");
    }
}

#[tokio::test]
async fn accuracy_git_alias_and_explicit_revision_positions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(root, &["config", "alias.cmt", "commit"]);
    git(root, &["branch", "RE"]);
    fs::write(root.join("README.md"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (input, expected) in [("git cmt", "cmt"), ("git diff RE", "RE")] {
        settle(&engine, &mut rx, input, root, expected).await;
        let result = engine.complete(input, input.len(), root, 1, None).await;
        assert_eq!(result.candidates[0].text, expected, "{input}");
    }
    let result = engine
        .complete("git diff RE -- other", "git diff RE".len(), root, 20, None)
        .await;
    assert!(
        result.candidates.iter().any(|c| c.text == "RE")
            && result
                .candidates
                .iter()
                .all(|c| !c.candidate_type.is_path()),
        "{result:?}"
    );
}

#[tokio::test]
async fn accuracy_short_path_prefix_survives_large_directory_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("large")).unwrap();
    fs::write(root.join("large/report.txt"), "").unwrap();
    for i in 0..35 {
        fs::create_dir(root.join(format!("large/report.txt-archive-{i:02}"))).unwrap();
    }
    let engine = engine();
    for (input, cwd, expected) in [
        ("cat large/report", root.to_owned(), "large/report.txt"),
        ("cat ./large/report", root.to_owned(), "./large/report.txt"),
        ("cat ./report", root.join("large"), "report.txt"),
        ("cat ./report.txt", root.join("large"), "report.txt"),
    ] {
        for limit in [1, 30, 500] {
            let result = engine.complete(input, input.len(), &cwd, limit, None).await;
            assert_eq!(result.candidates[0].text, expected, "{input}");
        }
    }
}

#[tokio::test]
async fn accuracy_embedded_subcommands_rank_unique_prefix_and_single_omission() {
    let dir = tempfile::tempdir().unwrap();
    let mut engine = engine();
    engine.environment.write().variable_state.paths.clear();
    engine.loader = Some(JsonCompletionLoader::with_dirs(Vec::new()));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for command in [
        "git", "cargo", "docker", "kubectl", "npm", "gh", "rustup", "go", "pip", "brew",
    ] {
        let definition = engine
            .loader
            .as_ref()
            .unwrap()
            .load_command_completion(command)
            .unwrap()
            .unwrap();
        let mut tested = 0;
        for sub in &definition.subcommands {
            let name = &sub.name;
            if name.len() < 5 || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
                continue;
            }
            let prefix = &name[..name.len() - 1];
            let omission = format!("{}{}", &name[..name.len() - 2], &name[name.len() - 1..]);
            // Exclude abbreviations that could be a literal prefix of another name.
            if definition
                .subcommands
                .iter()
                .flat_map(|s| std::iter::once(&s.name).chain(&s.aliases))
                .any(|n| n.starts_with(&omission) || (n != name && n.starts_with(prefix)))
            {
                continue;
            }
            for token in [prefix, &omission] {
                let input = format!("{command} {token}");
                let result = settle(&engine, &mut rx, &input, dir.path(), name).await;
                assert_eq!(&result.candidates[0].text, name, "{input}");
            }
            tested += 1;
        }
        assert!(tested > 0, "{command}");
    }
}

#[tokio::test]
async fn accuracy_git_modes_restrict_paths_and_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(root, &["branch", "RE-feature"]);
    fs::write(root.join("README.md"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for mode in ["--hard", "--soft", "--merge", "--keep", "--mixed"] {
        let input = format!("git reset {mode} RE");
        let result = settle(&engine, &mut rx, &input, root, "RE-feature").await;
        assert!(
            !result.candidates.iter().any(|c| c.candidate_type.is_path()),
            "{input}: {result:?}"
        );
    }
    let input = "git reset -q --hard HE";
    let result = engine.complete(input, input.len(), root, 100, None).await;
    assert!(
        result.candidates.iter().any(|c| c.text == "HEAD"),
        "{input}: {result:?}"
    );
    for input in [
        "git diff --no-index --stat README.md RE",
        "git diff --no-index -- -file RE",
        "git diff --no-index RE",
        "git diff --no-index a RE",
        "git diff --no-index -- RE",
    ] {
        let result = engine.complete(input, input.len(), root, 100, None).await;
        assert_eq!(result.candidates.len(), 1, "{input}: {result:?}");
        assert_eq!(result.candidates[0].text, "README.md");
    }
    for input in [
        "git reset --hard HEAD RE",
        "git reset --hard HEAD -- RE",
        "git diff --no-index a b RE",
        "git diff --no-index -- -file b RE",
    ] {
        let result = engine.complete(input, input.len(), root, 100, None).await;
        assert!(result.candidates.is_empty(), "{input}: {result:?}");
    }
}
