use super::*;
use std::fs;
use tokio::sync::mpsc::UnboundedReceiver;

fn engine() -> IntegratedCompletionEngine {
    let env = Environment::new_isolated();
    env.write().unset_shell_var("GIT_DIR");
    env.write().unset_shell_var("GIT_WORK_TREE");
    env.write()
        .set_shell_var("DOGESH_EXTERNAL_COMPLETER".into(), String::new());
    env.write()
        .set_shell_var("DOGESH_COMPLETION_FISH_FALLBACK".into(), "off".into());
    let mut engine = IntegratedCompletionEngine::new(env);
    engine.initialize_command_completion().unwrap();
    engine
}

#[test]
fn git_global_option_values_preserve_subcommand_and_option_context() {
    let engine = engine();
    for (input, subcommand) in [
        ("git -c color.ui=false commit --a", "commit"),
        ("git -C /somewhere switch topic", "switch"),
        (
            "git --git-dir repo/.git --work-tree repo switch topic",
            "switch",
        ),
        (
            "git --namespace topic --work-tree=repo checkout foo",
            "checkout",
        ),
    ] {
        let parsed = engine.convert_to_parsed_command_line(input, input.len());
        assert_eq!(parsed.subcommand_path, vec![subcommand], "{input}");
    }
    for input in ["git -C ", "git -C 2>/dev/null re", "git --work-tree re"] {
        let parsed = engine.convert_to_parsed_command_line(input, input.len());
        assert!(
            matches!(
                engine.argument_type_for_completion_context(&parsed),
                Some(ArgumentType::Directory)
            ),
            "{input}: {parsed:?}"
        );
    }
}

#[tokio::test]
async fn embedded_repeated_options_remain_available() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    for (input, expected) in [
        ("grep -e foo -", "-e"),
        ("grep --regexp foo --", "--regexp"),
        ("grep -f patterns -", "-f"),
        ("git -C /tmp -", "-C"),
        ("git -c color.ui=false -", "-c"),
        ("git commit -m first -", "-m"),
        ("code --install-extension first --", "--install-extension"),
    ] {
        let result = engine
            .complete(input, input.len(), dir.path(), 100, None)
            .await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{input}: {:?}",
            result.candidates
        );
    }
}

#[tokio::test]
async fn option_synonyms_do_not_hide_different_subcommand_options() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    for (input, expected) in [
        ("git -p fetch --pr", "--prune"),
        ("git -p commit --pa", "--patch"),
    ] {
        let result = engine
            .complete(input, input.len(), dir.path(), 100, None)
            .await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{input}: {:?}",
            result.candidates
        );
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args([
            "-c",
            "user.name=Completion Test",
            "-c",
            "user.email=completion@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
}

async fn settle(
    engine: &IntegratedCompletionEngine,
    rx: &mut UnboundedReceiver<()>,
    input: &str,
    cwd: &Path,
    expected: &str,
) -> CompletionResult {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let result = engine.complete(input, input.len(), cwd, 100, None).await;
        if result.candidates.iter().any(|c| c.text == expected) {
            return result;
        }
        tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("{input}: expected {expected}, got {:?}", result.candidates))
            .unwrap();
    }
}

#[tokio::test]
async fn operand_triggers_use_paths_only_after_git_revision_separator() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("repo")).unwrap();
    fs::write(root.join("zzprobe.txt"), "").unwrap();
    fs::write(root.join("repo/zzprobe.rs"), "").unwrap();
    engine.environment.write().variable_state.paths.clear();
    let generation = engine.dynamic.refresh_generation();
    for input in [
        "git diff -- zzprobe",
        "git checkout -- zzprobe",
        "git log HEAD -- zzprobe",
        "git show HEAD '--' zzprobe",
        "git reset HEAD -- zzprobe",
        "sudo git -C repo diff 2>log -- zzprobe",
        "git -C repo log -- file zzprobe",
        "git diff -C -- zzprobe",
        "git -C repo log -C -- zzprobe",
        "git show -c -- zzprobe",
    ] {
        let result = engine.complete(input, input.len(), root, 20, None).await;
        assert_eq!(
            result.disposition,
            CompletionDisposition::Allowed,
            "{input}"
        );
        assert_eq!(result.candidates.len(), 1, "{input}: {result:?}");
        let expected = if input.contains("-C repo") {
            "zzprobe.rs"
        } else {
            "zzprobe.txt"
        };
        assert_eq!(result.candidates[0].text, expected, "{input}");
        assert_eq!(engine.dynamic.refresh_generation(), generation, "{input}");
    }
}

#[test]
fn operand_triggers_ignore_later_options_redirects_and_option_values() {
    let engine = engine();
    for (input, provider) in [
        ("git diff zzprobe -- other", "git.revision"),
        ("git log > -- zzprobe", "git.revision"),
        ("git -c -- diff zzprobe", "git.revision"),
        ("git switch -- zzprobe", "git.branch"),
        ("git switch -f zzprobe", "git.branch"),
        ("git switch --conflict diff3 zzprobe", "git.branch"),
        ("git checkout -d zzprobe", "git.revision"),
        (
            "git checkout --detach --no-detach zzprobe",
            "git.checkout_target",
        ),
        ("git checkout --no-detach -d zzprobe", "git.revision"),
        (
            "git checkout -qd --no-detach zzprobe",
            "git.checkout_target",
        ),
        (
            "git checkout -d --no-detach --detach zzprobe",
            "git.revision",
        ),
        ("git checkout --detach zzprobe --no-detach", "git.revision"),
        ("git checkout -d 2> --no-detach zzprobe", "git.revision"),
        (
            "git checkout -d --conflict --no-detach zzprobe",
            "git.revision",
        ),
        ("git checkout -b topic --no-detach zzprobe", "git.revision"),
        ("git switch --detach --no-detach zzprobe", "git.branch"),
        ("git switch --no-detach --detach zzprobe", "git.revision"),
        ("git switch -d zzprobe -- --no-detach", "git.revision"),
        ("git checkout -qb topic zzprobe", "git.revision"),
        ("git switch --no-guess zzprobe", "git.branch"),
        ("git switch -c topic zzprobe", "git.revision"),
        ("git switch --detach zzprobe", "git.revision"),
        (
            "git -c core.filemode=false checkout zzprobe",
            "git.checkout_target",
        ),
        ("git -C repo switch --force zzprobe", "git.branch"),
        ("git checkout -b topic zzprobe", "git.revision"),
        ("git checkout -Btopic zzprobe", "git.revision"),
        ("git checkout --orphan topic zzprobe", "git.revision"),
        ("git checkout zzprobe -b later", "git.checkout_target"),
        ("git branch -m zzprobe", "git.branch"),
        ("git commit -C zzprobe", "git.revision"),
        ("git -C repo commit -c zzprobe", "git.revision"),
        ("git checkout zzprobe -- other", "git.checkout_target"),
    ] {
        let cursor = input.find("zzprobe").unwrap() + "zzprobe".len();
        let parsed = engine.convert_to_parsed_command_line(input, cursor);
        assert!(
            matches!(
                engine.argument_type_for_completion_context(&parsed),
                Some(ArgumentType::Dynamic { provider: actual, .. }) if actual == provider
            ),
            "{input}: {parsed:?}"
        );
    }
}

#[tokio::test]
async fn operand_triggers_resolve_copy_and_config_flags_in_their_git_subcommand() {
    let engine = engine();
    let root = tempfile::tempdir().unwrap();
    for (input, expected) in [
        ("git clone -c key=value --con", "--config"),
        ("git branch --cop", "--copy"),
        ("git branch -", "-C"),
    ] {
        let result = engine
            .complete(input, input.len(), root.path(), 100, None)
            .await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{input}"
        );
    }
    for input in [
        "git clone -c key=value repo target",
        "git clone --config=key=value repo target",
        "git clone --depth 1 repo target",
        "git clone --quiet --no-tags repo target",
        "git clone --filter=blob:none repo target",
        "git clone --filter blob:none -o upstream repo target",
        "git clone -j4 --reference local repo target",
        "git clone -qb main repo target",
        "git clone --server-option key=value repo target",
        "git clone --ref-format reftable --revision main repo target",
        "git clone --bundle-uri uri repo target",
        "git clone --object-storage-format format repo target",
        "git clone --depth=1 -b main repo target",
        "git clone -bmain --single-branch repo target",
        "git clone --branch 2>out main repo target",
    ] {
        assert_eq!(
            engine.generic_completion_at(input, input.len()),
            GenericCompletion::Directory,
            "{input}"
        );
    }
}

#[tokio::test]
async fn operand_triggers_keep_matching_files_out_of_branch_and_start_point_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(root, &["branch", "zzprobe-branch"]);
    git(
        root,
        &["update-ref", "refs/remotes/origin/zzremote", "HEAD"],
    );
    fs::create_dir(root.join("origin")).unwrap();
    fs::write(root.join("origin/zzremote.txt"), "").unwrap();
    fs::write(root.join("zzprobe.txt"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (input, expected, suffix) in [
        ("git switch -f zzprobe", "zzprobe-branch", "-branch"),
        (
            "git checkout --no-detach --detach zzprobe",
            "zzprobe-branch",
            "-branch",
        ),
        (
            "git switch -d --no-detach zzprobe",
            "zzprobe-branch",
            "-branch",
        ),
        ("git checkout -b topic zzprobe", "zzprobe-branch", "-branch"),
        (
            "sudo git -C . switch -C topic zzprobe",
            "zzprobe-branch",
            "-branch",
        ),
        ("git checkout -t origin/zzrem", "origin/zzremote", "ote"),
        ("git switch --track origin/zzrem", "origin/zzremote", "ote"),
        (
            "git checkout -b topic origin/zzrem",
            "origin/zzremote",
            "ote",
        ),
    ] {
        let result = settle(&engine, &mut rx, input, root, expected).await;
        assert!(
            result
                .candidates
                .iter()
                .all(|c| !c.candidate_type.is_path()),
            "{input}: {result:?}"
        );
        assert_eq!(
            engine.ghost_completion(input, input.len(), root, None),
            Some(format!("{input}{suffix}"))
        );
    }
    let input = "git checkout --detach --no-detach zzprobe";
    let result = settle(&engine, &mut rx, input, root, "zzprobe-branch").await;
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.text == "zzprobe.txt" && c.candidate_type.is_path()),
        "{result:?}"
    );
    for (input, expected) in [
        ("git checkout -d --no-de", "--no-detach"),
        ("git switch --detach --no-de", "--no-detach"),
        ("git checkout -d --no-detach --det", "--detach"),
        ("git switch --no-detach --detach --no-de", "--no-detach"),
    ] {
        let result = engine.complete(input, input.len(), root, 100, None).await;
        assert!(
            result.candidates.iter().any(|c| c.text == expected),
            "{input}: {result:?}"
        );
    }
    // Both caches are warm. Implicit tracking cannot use a local name or HEAD.
    for input in ["git checkout -t zzprobe", "git switch --track HE"] {
        let result = engine.complete(input, input.len(), root, 100, None).await;
        assert!(result.candidates.is_empty(), "{input}: {result:?}");
        assert!(
            engine
                .ghost_completion(input, input.len(), root, None)
                .is_none()
        );
    }
}

#[tokio::test]
async fn git_directory_options_scope_dynamic_paths_and_cached_ghosts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for (name, branch) in [("repo-a", "only_a"), ("repo b", "only_b")] {
        let repo = root.join(name);
        fs::create_dir(&repo).unwrap();
        fs::create_dir(repo.join("nested")).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "--allow-empty", "-qm", "fixture"]);
        git(&repo, &["branch", branch]);
        fs::write(repo.join(format!("file_{branch}")), "").unwrap();
        fs::write(repo.join("-r"), "").unwrap();
    }
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    engine
        .environment
        .write()
        .set_shell_var("HOME".into(), root.display().to_string());
    for (prefix, expected) in [
        ("git -C repo-a", "only_a"),
        ("git 2>/dev/null -C repo-a", "only_a"),
        ("git -C 2>/dev/null repo-a", "only_a"),
        ("git -c 2>/dev/null color.ui=false -C repo-a", "only_a"),
        ("git -C 'repo b'", "only_b"),
        ("git -C 'repo b' -C nested", "only_b"),
        ("git -C '' -C'repo b'", "only_b"),
        ("git -c color.ui=false -C'repo b'", "only_b"),
        (r"git -C ~/repo\ b", "only_b"),
        ("sudo git -C 'repo b'", "only_b"),
        ("git -C repo-a", "only_a"),
    ] {
        let input = format!("{prefix} switch only_");
        let result = settle(&engine, &mut rx, &input, &root, expected).await;
        assert_eq!(
            result
                .candidates
                .iter()
                .filter(|c| c.text.starts_with("only_"))
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            vec![expected]
        );
        assert_eq!(
            engine.ghost_completion(&input, input.len(), &root, None),
            Some(format!("{prefix} switch {expected}"))
        );
    }
    let input = "git -C 'repo b' checkout file_";
    settle(&engine, &mut rx, input, &root, "file_only_b").await;
    let input = "git -C 'repo b' -C nes";
    let result = engine.complete(input, input.len(), &root, 100, None).await;
    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.text.trim_end_matches('/') == "nested"
                && c.candidate_type == CandidateType::Directory),
        "{:?}",
        result.candidates
    );
    let input = "git -C repo-a switch only_ -C 'repo b'";
    let cursor = "git -C repo-a switch only_".len();
    let result = engine.complete(input, cursor, &root, 100, None).await;
    assert!(result.candidates.iter().any(|c| c.text == "only_a"));
    assert!(!result.candidates.iter().any(|c| c.text == "only_b"));
    let input = "git -C 'repo b' -C nested add ";
    let result = settle(&engine, &mut rx, input, &root, "../file_only_b").await;
    assert!(result.candidates.iter().all(|c| !c.text.contains("only_a")));
    let input = "git -C 'repo b' add ";
    let result = settle(&engine, &mut rx, input, &root, "-r").await;
    let candidate = result
        .candidates
        .into_iter()
        .find(|c| c.text == "-r")
        .unwrap();
    use skim::SkimItem;
    let formatted = crate::completion::shell_path::format_candidates_for_token(
        engine.to_candidates(vec![candidate]),
        None,
    );
    assert_eq!(formatted[0].output(), "./-r");
}

#[tokio::test]
async fn git_inline_home_is_literal_while_a_separate_home_expands() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let home = root.join("home");
    fs::create_dir_all(home.join("repo-home")).unwrap();
    fs::create_dir_all(root.join("~/repo-literal")).unwrap();
    let engine = engine();
    engine
        .environment
        .write()
        .set_shell_var("HOME".into(), home.display().to_string());
    for (input, expected) in [
        ("git --work-tree=~/rep", "repo-literal"),
        ("sudo git --git-dir=~/rep", "repo-literal"),
        ("git --work-tree ~/rep", "repo-home"),
    ] {
        let result = engine.complete(input, input.len(), &root, 100, None).await;
        let paths: Vec<_> = result
            .candidates
            .iter()
            .map(|c| c.text.trim_end_matches('/'))
            .collect();
        assert_eq!(paths, [format!("~/{expected}")], "{input}");
        let (filesystem, _, _) = engine
            .filesystem_context_for_input(input, input.len(), &root)
            .unwrap();
        assert!(
            filesystem
                .lookup_directory("~", true)
                .join(expected)
                .is_dir(),
            "{input}"
        );
    }
}

#[tokio::test]
async fn git_dir_accepts_directories_and_gitfiles_but_not_ordinary_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    git(
        &root,
        &["init", "-q", "--separate-git-dir=metadata", "work"],
    );
    let work = root.join("work");
    assert!(work.join(".git").is_file());
    fs::write(work.join(".gitignore"), "").unwrap();
    git(&work, &["commit", "--allow-empty", "-qm", "fixture"]);
    git(&work, &["branch", "zzgitfile"]);
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (input, expected) in [
        ("git --git-dir=work/.gi", "work/.git"),
        ("git --git-dir met", "metadata"),
    ] {
        let result = engine.complete(input, input.len(), &root, 100, None).await;
        assert!(
            result
                .candidates
                .iter()
                .any(|c| c.text.trim_end_matches('/') == expected),
            "{input}: {result:?}"
        );
        assert!(
            !result
                .candidates
                .iter()
                .any(|c| c.text.ends_with(".gitignore"))
        );
    }
    settle(
        &engine,
        &mut rx,
        "git --git-dir=work/.git switch zzgit",
        &root,
        "zzgitfile",
    )
    .await;
}

#[tokio::test]
async fn git_explicit_targets_partition_refs_worktrees_and_ghosts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = root.join("repo b");
    fs::create_dir(&repo).unwrap();
    for (cwd, suffix) in [(&root, "local"), (&repo, "other")] {
        git(cwd, &["init", "-q"]);
        git(cwd, &["commit", "--allow-empty", "-qm", "fixture"]);
        git(cwd, &["branch", &format!("zzbranch_{suffix}")]);
        git(
            cwd,
            &["config", &format!("alias.zzalias{suffix}"), "status"],
        );
        fs::write(cwd.join(format!("zzprobe_{suffix}")), "").unwrap();
    }
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (prefix, expected) in [
        ("git", "zzbranch_local"),
        ("GIT_DIR='repo b/.git' git", "zzbranch_other"),
        (r"env GIT_DIR=repo\ b/.git git", "zzbranch_other"),
        ("env 'GIT_DIR=repo b/.git' git", "zzbranch_other"),
        (
            "env -u 2>log GIT_DIR GIT_DIR='repo b/.git' git",
            "zzbranch_other",
        ),
        ("env -iuGIT_DIR GIT_DIR='repo b/.git' git", "zzbranch_other"),
        (
            "env GIT_DIR=$(touch marker) git --git-dir=.git",
            "zzbranch_local",
        ),
        ("P='repo b' GIT_DIR=$P/.git git", "zzbranch_other"),
        ("env -i GIT_DIR='repo b/.git' git", "zzbranch_other"),
        (
            "GIT_DIR=.git env GIT_DIR='repo b/.git' git",
            "zzbranch_other",
        ),
        ("GIT_DIR='repo b/.git' env -u GIT_DIR git", "zzbranch_local"),
        ("GIT_DIR='repo b/.git' git --git-dir=.git", "zzbranch_local"),
        ("GIT_DIR=../.git git -C 'repo b'", "zzbranch_local"),
        ("env -C 'repo b' GIT_DIR=.git git", "zzbranch_other"),
        ("env -C 'repo b' -C . GIT_DIR=.git git", "zzbranch_local"),
        (
            "env -C 'repo b' env -C . GIT_DIR=.git git",
            "zzbranch_other",
        ),
        (
            "env GIT_DIR='repo b/.git' env --unset=GIT_DIR git",
            "zzbranch_local",
        ),
        ("GIT_DIR='repo b/.git' echo ok | git", "zzbranch_local"),
        (
            "git --git-dir='repo b/.git' --work-tree='repo b'",
            "zzbranch_other",
        ),
        ("git --git-dir 'repo b/.git'", "zzbranch_other"),
        (
            r"sudo git --git-dir 2>log repo\ b/.git --work-tree repo\ b",
            "zzbranch_other",
        ),
        ("git --work-tree='repo b'", "zzbranch_local"),
        (
            "git --git-dir=.git --work-tree=. -C 'repo b'",
            "zzbranch_other",
        ),
        (
            "git -C 'repo b' --git-dir=../.git --work-tree=..",
            "zzbranch_local",
        ),
        (
            "git --git-dir=.git --git-dir='repo b/.git'",
            "zzbranch_other",
        ),
        ("git", "zzbranch_local"),
    ] {
        let input = format!("{prefix} switch zzbranch_");
        let result = settle(&engine, &mut rx, &input, &root, expected).await;
        assert_eq!(
            result
                .candidates
                .iter()
                .filter(|c| c.text.starts_with("zzbranch_"))
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            [expected],
            "{input}"
        );
        assert_eq!(
            engine.ghost_completion(&input, input.len(), &root, None),
            Some(format!("{prefix} switch {expected}")),
            "{input}"
        );
    }
    for (prefix, expected) in [
        ("GIT_WORK_TREE='repo b' git checkout --", "zzprobe_other"),
        (
            "env GIT_WORK_TREE='repo b' git checkout --",
            "zzprobe_other",
        ),
        (
            "GIT_WORK_TREE='repo b' git --work-tree=. checkout --",
            "zzprobe_local",
        ),
        ("env GIT_WORK_TREE='repo b' git status >", "zzprobe_local"),
        (
            "GIT_DIR='repo b/.git' GIT_WORK_TREE='repo b' git add",
            "zzprobe_other",
        ),
        (
            "git --git-dir='repo b/.git' --work-tree='repo b' checkout --",
            "zzprobe_other",
        ),
        ("sudo git --work-tree 'repo b' checkout --", "zzprobe_other"),
        ("git --git-dir='repo b/.git' checkout --", "zzprobe_local"),
        (
            "git --work-tree='repo b' --work-tree=. checkout --",
            "zzprobe_local",
        ),
        (
            "git --git-dir='repo b/.git' --work-tree='repo b' status >",
            "zzprobe_local",
        ),
        ("git --work-tree=missing status >", "zzprobe_local"),
        (
            "git --git-dir=.git --work-tree='repo b' add",
            "zzprobe_other",
        ),
        ("git --git-dir=.git --work-tree=. add", "zzprobe_local"),
    ] {
        let input = format!("{prefix} zzprobe_");
        let result = settle(&engine, &mut rx, &input, &root, expected).await;
        assert!(
            result
                .candidates
                .iter()
                .all(|c| !c.text.starts_with("zzprobe_") || c.text == expected),
            "{input}: {:?}",
            result.candidates
        );
        let (fs, _, _) = engine
            .filesystem_context_for_input(&input, input.len(), &root)
            .unwrap();
        let cwd = if expected == "zzprobe_local" {
            &root
        } else {
            &repo
        };
        assert_eq!(fs.current_dir().canonicalize().unwrap(), *cwd, "{input}");
    }
    let input = "git --git-dir='repo b/.git' zzalias";
    fs::write(root.join("zzalias-file"), "").unwrap();
    let first = engine.complete(input, input.len(), &root, 100, None).await;
    assert_eq!(
        first.disposition,
        CompletionDisposition::Pending,
        "{first:?}"
    );
    let result = settle(&engine, &mut rx, input, &root, "zzaliasother").await;
    assert!(
        !result
            .candidates
            .iter()
            .any(|c| matches!(c.text.as_str(), "zzaliaslocal" | "zzalias-file"))
    );

    // Nested completions only inspect local files. Use the same tree as TAB.
    for input in [
        "echo $(git --work-tree='repo b' checkout -- zzprobe_)",
        "echo $(env GIT_WORK_TREE='repo b' git checkout -- zzprobe_)",
    ] {
        let result = engine
            .complete(input, input.len() - 1, &root, 100, None)
            .await;
        assert!(
            result.candidates.iter().any(|c| c.text == "zzprobe_other"),
            "{input}: {result:?}"
        );
    }

    // If Git starts inside the selected tree, paths stay relative to that subdirectory.
    let input = "git -C 'repo b' --git-dir=../.git --work-tree=.. checkout -- zzprobe_";
    let result = engine.complete(input, input.len(), &root, 100, None).await;
    assert!(
        result.candidates.iter().any(|c| c.text == "zzprobe_other"),
        "{result:?}"
    );
    let input = "git --work-tree='repo b' --git-dir=re";
    let (filesystem, _, _) = engine
        .filesystem_context_for_input(input, input.len(), &root)
        .unwrap();
    assert_eq!(filesystem.current_dir(), root);

    for input in [
        "git --git-dir=missing switch zzbranch_",
        "git --work-tree missing checkout -- zzprobe_",
        "GIT_DIR=missing git switch zzbranch_",
        "env GIT_WORK_TREE=missing git checkout -- zzprobe_",
        "env -C '' git switch zzbranch_",
        "GIT_DIR=$(touch marker) git switch zzbranch_",
        "env GIT_WORK_TREE=$(touch marker) git checkout -- zzprobe_",
    ] {
        let result = engine.complete(input, input.len(), &root, 100, None).await;
        assert!(
            result.candidates.is_empty(),
            "{input}: {:?}",
            result.candidates
        );
        assert!(
            engine
                .ghost_completion(input, input.len(), &root, None)
                .is_none()
        );
    }
    assert!(!root.join("marker").exists());
    let input = "git switch zzbranch_";
    engine
        .environment
        .write()
        .set_shell_var("GIT_DIR".into(), "repo b/.git".into());
    settle(&engine, &mut rx, input, &root, "zzbranch_local").await;
    engine
        .environment
        .write()
        .export_shell_var("GIT_DIR".into());
    settle(&engine, &mut rx, input, &root, "zzbranch_other").await;
    for wrapped in ["gwt zzbranch_", "gpr --base zzbranch_"] {
        settle(&engine, &mut rx, wrapped, &root, "zzbranch_other").await;
    }
    assert_eq!(
        engine
            .ghost_completion(input, input.len(), &root, None)
            .as_deref(),
        Some("git switch zzbranch_other")
    );
    settle(
        &engine,
        &mut rx,
        "env -i git switch zzbranch_",
        &root,
        "zzbranch_local",
    )
    .await;
    engine.environment.write().unset_shell_var("GIT_DIR");
    settle(&engine, &mut rx, input, &root, "zzbranch_local").await;
}

#[tokio::test]
async fn external_git_completion_receives_original_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    let engine = engine();
    engine.environment.write().set_shell_var(
        "DOGESH_EXTERNAL_COMPLETER".into(),
        "printf 'zz-context\\t%s\\n' \"$PWD\"".into(),
    );
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    let input = "git -C nested unknown zz";
    let result = settle(&engine, &mut rx, input, &root, "zz-context").await;
    let candidate = result
        .candidates
        .iter()
        .find(|c| c.text == "zz-context")
        .unwrap();
    assert_eq!(candidate.description.as_deref(), root.to_str());
    // A previously unknown subcommand may come from an external Git plugin.
    fs::write(root.join("zz-local-file"), "").unwrap();
    let result = settle(&engine, &mut rx, "git zz-", &root, "zz-context").await;
    assert!(!result.candidates.iter().any(|c| c.text == "zz-local-file"));
}

#[tokio::test]
async fn git_redirect_targets_use_shell_directory_even_with_invalid_git_directory() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("repo")).unwrap();
    fs::write(dir.path().join("out_shell"), "").unwrap();
    fs::write(dir.path().join("repo/out_git"), "").unwrap();
    let engine = engine();
    for input in ["git -C repo status > out", "git -C missing status > out"] {
        let result = engine
            .complete(input, input.len(), dir.path(), 50, None)
            .await;
        assert_eq!(result.disposition, CompletionDisposition::Allowed);
        assert_eq!(
            result
                .candidates
                .iter()
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>(),
            vec!["out_shell"],
            "{input}"
        );
    }
}

#[path = "accuracy_tests.rs"]
mod accuracy_tests;

#[tokio::test]
async fn provider_context_git_remote_uses_decoded_operand_even_if_query_repeats_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["commit", "--allow-empty", "-qm", "fixture"]);
    for branch in [
        "origin/originOnly",
        "origin/topic",
        "upstream/originWrong",
        "upstream/upstreamOnly",
    ] {
        git(
            root,
            &["update-ref", &format!("refs/remotes/{branch}"), "HEAD"],
        );
    }
    fs::write(root.join("topic.txt"), "").unwrap();
    let engine = engine();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    engine.set_notifier(tx);
    for (input, expected) in [
        ("git fetch origin ori", "originOnly"),
        ("git fetch origin origin", "originOnly"),
        (r#"git fetch "origin" ori"#, "originOnly"),
        (r"git pull ori\gin to", "topic"),
        ("git pull 'origin' to", "topic"),
        ("git fetch origin to", "topic"),
        ("git pull origin to", "topic"),
        ("git fetch upstream up", "upstreamOnly"),
        ("git -C . fetch 'upstream' up", "upstreamOnly"),
        ("sudo git pull 'origin' to", "topic"),
    ] {
        let result = settle(&engine, &mut rx, input, root, expected).await;
        assert_eq!(result.candidates.len(), 1, "{input}: {result:?}");
        assert_eq!(
            engine.ghost_completion(input, input.len(), root, None),
            Some(format!("{} {expected}", input.rsplit_once(' ').unwrap().0)),
            "{input}"
        );
        assert_eq!(
            engine.generic_completion_at(input, input.len()),
            GenericCompletion::DeclaredValues,
            "{input}"
        );
    }
}
