//! Git-specific dynamic completion: branches, remotes, worktrees, aliases,
//! config keys, tags, stashes, and changed paths. `collect` dispatches by
//! provider id (the JSON-declared path); `collect_git_candidates` is the one
//! hand-written case the declarative path can't express (a bare subcommand
//! position where user aliases should complete alongside built-ins).
use super::{
    CachePolicy, CandidateType, CompletionContext, DynamicCommandCacheKind,
    DynamicCompletionProvider, EnhancedCandidate, ParsedCommandLine, collect_command_lines,
    dedup_sorted, runner,
};
use anyhow::Result;
use std::path::{Path, PathBuf};

/// Explicit paths are resolved once, before background work is scheduled.
/// With --work-tree alone Git still discovers the repository from cwd.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct GitTarget {
    pub(crate) cwd: PathBuf,
    pub(crate) git_dir: Option<PathBuf>,
    pub(crate) work_tree: Option<PathBuf>,
}

struct GitCommand {
    executable: String,
    target: GitTarget,
}

impl GitCommand {
    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = runner::command(&self.executable);
        command.current_dir(&self.target.cwd);
        // The shell may have unset or overridden these since startup. Only
        // the resolved target below represents the current invocation.
        command.env_remove("GIT_DIR").env_remove("GIT_WORK_TREE");
        // Background status must not refresh the index or compete for its lock.
        command.env("GIT_OPTIONAL_LOCKS", "0");
        // Pass only these resolved Git paths, never arbitrary prefix flags
        // or the command being edited.
        if let Some(path) = &self.target.git_dir {
            command.arg("--git-dir").arg(path);
        }
        if let Some(path) = &self.target.work_tree {
            command.arg("--work-tree").arg(path);
        }
        command.args(args);
        command
    }

    fn lines(&self, args: &[&str]) -> Result<Vec<String>> {
        collect_command_lines(self.command(args))
    }

    fn branches(&self, remote: Option<&str>) -> Result<Vec<String>> {
        let mut values =
            self.lines(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])?;
        values.extend(self.remote_branches(remote)?);
        Ok(dedup_sorted(values))
    }

    fn remote_branches(&self, remote: Option<&str>) -> Result<Vec<String>> {
        Ok(parse_remote_branches(
            &self.lines(&["for-each-ref", "--format=%(refname:short)", "refs/remotes"])?,
            remote,
        ))
    }
}

struct GitQuery<'a> {
    collector: &'a DynamicCompletionProvider,
    current_dir: &'a Path,
    target: Option<&'a GitTarget>,
    token: &'a str,
    cached_only: bool,
}

fn value_kind(name: &str) -> DynamicCommandCacheKind {
    DynamicCommandCacheKind::CommandValue {
        command: "git".into(),
        value_kind: name.into(),
    }
}

impl GitQuery<'_> {
    /// Keep the ordinary project cache for implicit discovery. Explicit
    /// invocations key both pending loads and cached values by all three paths.
    fn cached(
        &self,
        kind: DynamicCommandCacheKind,
        description: &str,
        load: impl FnOnce(&GitCommand) -> Result<Vec<String>> + Send + 'static,
    ) -> Vec<EnhancedCandidate> {
        let (scope_dir, kind) = if let Some(target) = self.target {
            (
                target.cwd.clone(),
                DynamicCommandCacheKind::GitScoped {
                    target: Box::new(target.clone()),
                    kind: Box::new(kind),
                },
            )
        } else {
            // Status paths are rebased to the invocation's own prefix.
            let dir = if kind == DynamicCommandCacheKind::GitChangedPath {
                super::canonicalize_path(self.current_dir)
            } else {
                self.collector.cached_project_root(self.current_dir)
            };
            (dir, kind)
        };
        let command = self
            .collector
            .resolve_command_path("git")
            .map(|executable| GitCommand {
                executable,
                target: self.target.cloned().unwrap_or_else(|| GitTarget {
                    cwd: self.current_dir.to_owned(),
                    git_dir: None,
                    work_tree: None,
                }),
            });
        self.collector.collect_cached_command_candidates(
            kind,
            scope_dir,
            self.token,
            description,
            self.cached_only,
            move || {
                let Some(command) = command else {
                    return Ok(Vec::new());
                };
                load(&command)
            },
        )
    }

    fn aliases(&self) -> Vec<EnhancedCandidate> {
        self.cached(value_kind("alias"), "git alias", |git| {
            let lines = git.lines(&["config", "--get-regexp", "^alias\\."])?;
            let values = lines
                .iter()
                .filter_map(|line| {
                    line.strip_prefix("alias.")?
                        .split_whitespace()
                        .next()
                        .map(str::to_owned)
                })
                .collect();
            Ok(dedup_sorted(values))
        })
    }

    fn revisions(&self, tracking: bool) -> Vec<EnhancedCandidate> {
        if tracking {
            return self.cached(value_kind("tracking-revision"), "git revision", |git| {
                let mut refs = git.lines(&[
                    "for-each-ref",
                    "--format=%(refname:strip=2)",
                    "refs/remotes",
                ])?;
                refs.retain(|name| name.contains('/') && !name.ends_with("/HEAD"));
                Ok(dedup_sorted(refs))
            });
        }
        self.cached(value_kind("revision"), "git revision", |git| {
            let mut values = git.lines(&[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/heads",
                "refs/tags",
                "refs/remotes",
            ])?;
            // These names are outside refs/ and need not exist (e.g. an
            // unborn HEAD). Resolve them only on the background cache fill.
            for name in ["HEAD", "FETCH_HEAD", "ORIG_HEAD"] {
                if !git
                    .lines(&["rev-parse", "--verify", "--quiet", name])?
                    .is_empty()
                {
                    values.push(name.to_string());
                }
            }
            Ok(dedup_sorted(values))
        })
    }

    fn changed_paths(&self) -> Vec<EnhancedCandidate> {
        let mut candidates = self.cached(
            DynamicCommandCacheKind::GitChangedPath,
            "git changed path",
            |git| {
                let prefix = runner::collect_stdout(git.command(&["rev-parse", "--show-prefix"]))?;
                // Remove only Git's record terminator, never filename whitespace.
                let prefix = prefix.strip_suffix('\n').unwrap_or(&prefix);
                let status = runner::collect_stdout(git.command(&["status", "--porcelain", "-z"]))?;
                Ok(parse_status_porcelain_paths(&status)
                    .into_iter()
                    .map(|path| relative_status_path(&path, prefix))
                    .collect())
            },
        );
        for candidate in &mut candidates {
            candidate.candidate_type = if candidate.text.ends_with('/') {
                CandidateType::Directory
            } else {
                CandidateType::File
            };
        }
        candidates
    }
}

pub(super) fn collect(
    collector: &DynamicCompletionProvider,
    request: &super::registry::DynamicProviderRequest<'_>,
) -> Option<Vec<EnhancedCandidate>> {
    let provider = request.provider.as_str();
    let parsed = request.parsed_command_line;
    let query = GitQuery {
        collector,
        current_dir: request.current_dir,
        target: request.git_target,
        token: &parsed.current_token,
        cached_only: request.cache_policy.is_cached_only(),
    };
    Some(match provider {
        "git.alias" => query.aliases(),
        "git.branch" => query.cached(DynamicCommandCacheKind::GitBranch, "git branch", |git| {
            git.lines(&["for-each-ref", "--format=%(refname:short)", "refs/heads"])
        }),
        "git.config_key" => query.cached(value_kind("config-key"), "git config key", |git| {
            Ok(dedup_sorted(git.lines(&[
                "config",
                "--name-only",
                "--list",
            ])?))
        }),
        "git.checkout_target" => query.cached(value_kind("checkout-target"), "git branch", |git| {
            git.branches(None)
        }),
        "git.changed_path" => query.changed_paths(),
        "git.remote" => query.cached(DynamicCommandCacheKind::GitRemote, "git remote", |git| {
            git.lines(&["remote"])
        }),
        "git.remote_branch" | "git.push_branch" => {
            let remote = selected_remote(parsed);
            let name = remote.as_deref().unwrap_or("*");
            if provider == "git.remote_branch" {
                query.cached(
                    value_kind(&format!("remote-branch:{name}")),
                    "git remote branch",
                    move |git| git.remote_branches(remote.as_deref()),
                )
            } else {
                query.cached(
                    value_kind(&format!("push-branch:{name}")),
                    "git branch",
                    move |git| git.branches(remote.as_deref()),
                )
            }
        }
        "git.revision" => query.revisions(request.scope == Some("tracking")),
        "git.stash" => query.cached(value_kind("stash"), "git stash", |git| {
            Ok(parse_stash_refs(&git.lines(&["stash", "list"])?))
        }),
        "git.tag" => query.cached(value_kind("tag"), "git tag", |git| git.lines(&["tag"])),
        "git.worktree" => query.cached(
            DynamicCommandCacheKind::GitWorktree,
            "git worktree",
            |git| {
                Ok(git
                    .lines(&["worktree", "list", "--porcelain"])?
                    .into_iter()
                    .filter_map(|line| line.strip_prefix("worktree ").map(str::to_string))
                    .collect())
            },
        ),
        _ => {
            return super::platform::collect(
                collector,
                provider,
                parsed,
                request.current_dir,
                query.cached_only,
            );
        }
    })
}

fn selected_remote(parsed: &ParsedCommandLine) -> Option<String> {
    // This provider is selected for the branch slot. The preceding operand
    // is still a remote when the branch prefix happens to be identical.
    parsed
        .specified_arguments
        .first()
        .map(|raw| crate::completion::shell_path::decode_literal_word(raw))
        .filter(|remote| !remote.is_empty())
}

impl DynamicCompletionProvider {
    /// A bare subcommand can offer aliases alongside the JSON command names.
    pub(crate) fn collect_git_candidates(
        &self,
        parsed: &ParsedCommandLine,
        current_dir: &Path,
        cache_policy: CachePolicy,
        target: Option<&GitTarget>,
    ) -> Vec<EnhancedCandidate> {
        // A first argument without a static prefix uses the declared git.alias
        // provider, which lets a cold Tab wait for its first result.
        if !parsed.subcommand_path.is_empty()
            || !matches!(parsed.completion_context, CompletionContext::SubCommand)
        {
            return Vec::new();
        }
        let query = GitQuery {
            collector: self,
            current_dir,
            target,
            token: &parsed.current_token,
            cached_only: cache_policy.is_cached_only(),
        };
        let mut candidates = query.aliases();
        for candidate in &mut candidates {
            candidate.candidate_type = CandidateType::SubCommand;
        }
        candidates
    }
}

/// Git status paths are repository-relative even when invoked below its root.
/// Work lexically so deleted files and untracked directories remain completable.
fn relative_status_path(path: &str, prefix: &str) -> String {
    let path_parts: Vec<_> = Path::new(path).components().collect();
    let prefix_parts: Vec<_> = Path::new(prefix).components().collect();
    let common = path_parts
        .iter()
        .zip(&prefix_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut relative = std::path::PathBuf::new();
    for _ in common..prefix_parts.len() {
        relative.push("..");
    }
    for component in &path_parts[common..] {
        relative.push(component.as_os_str());
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    let mut relative = relative.to_string_lossy().into_owned();
    if path.ends_with('/') {
        relative.push('/');
    }
    relative
}

pub(super) fn parse_remote_branches(lines: &[String], remote: Option<&str>) -> Vec<String> {
    let mut values = Vec::new();
    for line in lines {
        if line.ends_with("/HEAD") || line == "HEAD" {
            continue;
        }
        let Some((candidate_remote, branch)) = line.split_once('/') else {
            continue;
        };
        if branch.is_empty() {
            continue;
        }
        if let Some(remote) = remote
            && !remote.is_empty()
            && candidate_remote != remote
        {
            continue;
        }
        values.push(branch.to_string());
    }
    dedup_sorted(values)
}

pub(super) fn parse_stash_refs(lines: &[String]) -> Vec<String> {
    dedup_sorted(
        lines
            .iter()
            .filter_map(|line| line.split(':').next().map(str::to_string))
            .collect(),
    )
}

pub(super) fn parse_status_porcelain_paths(output: &str) -> Vec<String> {
    let records = output
        .split('\0')
        .filter(|record| !record.is_empty())
        .collect::<Vec<_>>();
    let mut values = Vec::new();
    let mut index = 0;
    while index < records.len() {
        let record = records[index];
        if record.len() < 4 {
            index += 1;
            continue;
        }
        let status = &record[..2];
        let path = &record[3..];
        if !path.is_empty() {
            values.push(path.to_string());
        }
        if status.contains('R') || status.contains('C') {
            index += 2;
        } else {
            index += 1;
        }
    }
    // Whitespace, including an all-space name, is valid filename content.
    values.sort();
    values.dedup();
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;
    use std::time::Duration;

    #[test]
    fn git_background_queries_keep_paths_separate_and_disable_optional_locks() {
        let git = GitCommand {
            executable: "git".into(),
            target: GitTarget {
                cwd: "cwd".into(),
                git_dir: Some("repo b/.git".into()),
                work_tree: Some("repo b".into()),
            },
        };
        let cmd = git.command(&["status", "--porcelain", "-z"]);
        assert_eq!(cmd.get_current_dir(), Some(Path::new("cwd")));
        for name in ["GIT_DIR", "GIT_WORK_TREE"] {
            assert!(
                cmd.get_envs()
                    .any(|(key, value)| key == name && value.is_none())
            );
        }
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "--git-dir",
                "repo b/.git",
                "--work-tree",
                "repo b",
                "status",
                "--porcelain",
                "-z"
            ]
        );
        assert!(
            cmd.get_envs()
                .any(|(key, value)| key == "GIT_OPTIONAL_LOCKS"
                    && value == Some(std::ffi::OsStr::new("0")))
        );
    }

    #[test]
    fn changed_paths_preserve_whitespace_and_rename_destination() {
        assert_eq!(
            parse_status_porcelain_paths("??  padded.txt \0??    \0R   new.txt \0old.txt\0"),
            vec!["   ", " new.txt ", " padded.txt "]
        );
    }

    #[test]
    fn changed_paths_rebase_untracked_directories_and_whitespace() {
        for (path, prefix, expected) in [
            ("sub/", "sub/", "./"),
            ("sub/", "sub/deep/", "../"),
            ("sub/child/", "sub/", "child/"),
            ("sub/ padded ", "sub/", " padded "),
            ("sub\n dir/file", "sub\n dir/", "file"),
        ] {
            assert_eq!(relative_status_path(path, prefix), expected);
        }
    }

    #[tokio::test]
    async fn changed_paths_are_relative_to_each_request_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap();
            assert!(output.status.success(), "{:?}", output);
        };
        git(&["init", "-q"]);
        git(&["config", "status.relativePaths", "false"]);
        git(&["config", "color.status", "always"]);
        std::fs::write(root.join("root.txt"), "root").unwrap();
        std::fs::write(sub.join("nested.txt"), "nested").unwrap();
        std::fs::write(sub.join("deleted.txt"), "deleted").unwrap();
        git(&["add", "."]);
        std::fs::remove_file(sub.join("deleted.txt")).unwrap();

        let provider = DynamicCompletionProvider::new(Environment::new_isolated());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        provider.runtime.set_notifier(tx);
        let changed_paths = |current_dir: &Path, token: &str, cached_only| {
            GitQuery {
                collector: &provider,
                current_dir,
                target: None,
                token,
                cached_only,
            }
            .changed_paths()
        };
        for (cwd, expected) in [
            (&root, vec!["root.txt", "sub/deleted.txt", "sub/nested.txt"]),
            (&sub, vec!["../root.txt", "deleted.txt", "nested.txt"]),
            (&root, vec!["root.txt", "sub/deleted.txt", "sub/nested.txt"]),
        ] {
            let mut values = changed_paths(cwd, "", false);
            if values.is_empty() {
                tokio::time::timeout(Duration::from_secs(5), rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
                values = changed_paths(cwd, "", true);
            }
            let mut texts: Vec<_> = values.into_iter().map(|c| c.text).collect();
            texts.sort();
            assert_eq!(texts, expected, "cwd={cwd:?}");
        }
        let values = changed_paths(&sub, "nest", true);
        assert_eq!(
            values.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            vec!["nested.txt"]
        );
    }

    #[test]
    fn git_parsers_normalize_remote_stash_and_status_values() {
        assert_eq!(
            parse_remote_branches(
                &[
                    "origin/HEAD".to_string(),
                    "origin/main".to_string(),
                    "upstream/release".to_string(),
                ],
                Some("origin"),
            ),
            vec!["main"]
        );
        assert_eq!(
            parse_stash_refs(&["stash@{0}: WIP".to_string()]),
            vec!["stash@{0}"]
        );
        assert_eq!(
            parse_status_porcelain_paths(" M src/lib.rs\0R  old.rs\0new.rs\0"),
            vec!["old.rs", "src/lib.rs"]
        );
    }
}
