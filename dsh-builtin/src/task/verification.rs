//! Per-shell evidence for explicitly named tasks. Never executes a task to check it.
use super::{Task, TaskDiscoveryRuntime, command_output_with_timeout};
use crate::{ShellProxy, project_context::find_project_root};
use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use dsh_types::Context;
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub type Session = Arc<Mutex<Book>>;

#[derive(Default)]
pub struct Book {
    watched: BTreeMap<(PathBuf, String), String>,
    runs: VecDeque<Run>,
}

struct Run {
    root: PathBuf,
    id: String,
    stamp: Option<u64>,
    started: DateTime<Utc>,
    code: i32,
}

impl Book {
    pub fn clear_runs(&mut self) {
        self.runs.clear();
    }
}

pub(super) struct Pending(Session, Run);

pub(super) fn start(proxy: &dyn ShellProxy, task: &Task, args: &[String]) -> Option<Pending> {
    // A filter or any other forwarded arguments describe a different scope.
    if !args.is_empty() {
        return None;
    }
    let root = find_project_root(&proxy.get_current_dir().ok()?);
    let book = proxy.verification_book();
    let tracked = book
        .lock()
        .watched
        .contains_key(&(root.clone(), task.id.clone()));
    // Some providers (notably Go) run from a parent module outside the
    // selected project. A snapshot of the child cannot vouch for that run.
    let stamp = if tracked
        && Path::new(&task.cwd)
            .canonicalize()
            .is_ok_and(|cwd| cwd.starts_with(&root))
    {
        fingerprint(proxy, &root)
    } else {
        None
    };
    Some(Pending(
        book,
        Run {
            root,
            id: task.id.clone(),
            stamp,
            started: Utc::now(),
            code: 0,
        },
    ))
}

impl Pending {
    pub(super) fn finish(mut self, code: i32) {
        self.1.code = code;
        let mut book = self.0.lock();
        book.runs
            .retain(|r| r.root != self.1.root || r.id != self.1.id);
        book.runs.push_front(self.1);
        book.runs.truncate(100);
    }
}

// Metadata only. Include ctime and inode to catch edits with a restored mtime.
// Never read project file contents or descend into submodules and symlinks.
fn fingerprint(proxy: &dyn ShellProxy, root: &Path) -> Option<u64> {
    let mut hash = DefaultHasher::new();
    let mut files = Vec::new();
    let limit = 20000;
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut marker = None;
    for parent in root.ancestors() {
        if parent.join(".git").try_exists().ok()? {
            marker = Some(parent);
            break;
        }
    }
    if let Some(repo) = marker {
        let rt = TaskDiscoveryRuntime::new(
            proxy.command_search_paths(),
            proxy.child_process_environment(),
        );
        let git = rt.resolve_program("git")?;
        if rt.child_env().keys().any(|key| {
            matches!(
                key.as_str(),
                "GIT_DIR" | "GIT_WORK_TREE" | "GIT_INDEX_FILE" | "GIT_COMMON_DIR"
            )
        }) {
            return None;
        }
        let run = |args: &[&str]| {
            let output = command_output_with_timeout(
                &git,
                args,
                repo,
                deadline.checked_duration_since(Instant::now())?,
                rt.child_env(),
            )
            .ok()?;
            // Git can succeed while warning about skipped directories.
            (output.status.success() && output.stderr.is_empty()).then_some(output.stdout)
        };
        run(&["rev-parse", "--verify", "HEAD"])?.hash(&mut hash);
        run(&["ls-files", "-z", "--stage"])?.hash(&mut hash);
        let names = run(&[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])?;
        for name in names.split(|&b| b == 0).filter(|s| !s.is_empty()) {
            let path = Path::new(std::ffi::OsStr::from_bytes(name));
            if files.len() >= limit
                || !path
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                return None;
            }
            files.push(repo.join(path));
        }
    } else {
        for item in walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .take(limit + 1)
        {
            let item = item.ok()?;
            if Instant::now() > deadline || files.len() >= limit {
                return None;
            }
            files.push(item.into_path());
        }
    }
    files.sort_unstable();
    for file in &files {
        if Instant::now() > deadline {
            return None;
        }
        file.hash(&mut hash);
        let meta = match file.symlink_metadata() {
            Ok(meta) => meta,
            // Git also lists tracked files deleted in the working tree.
            Err(e) if marker.is_some() && e.kind() == std::io::ErrorKind::NotFound => {
                "missing".hash(&mut hash);
                continue;
            }
            Err(_) => return None,
        };
        if meta.is_symlink() {
            // Only accept links whose target (or directory contents) is
            // already in the same snapshot. Do not walk through links.
            let target = file.canonicalize().ok()?;
            let i = files.partition_point(|path| path < &target);
            if !target.starts_with(marker.unwrap_or(root)) || !files.get(i)?.starts_with(&target) {
                return None;
            }
            target.hash(&mut hash);
        } else if !meta.is_file() && !(marker.is_none() && meta.is_dir()) {
            return None;
        }
        (
            meta.dev(),
            meta.ino(),
            meta.mode(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec(),
            meta.ctime(),
            meta.ctime_nsec(),
        )
            .hash(&mut hash);
    }
    Some(hash.finish())
}

#[derive(Serialize, Debug)]
struct Row<'a> {
    kind: &'a str,
    task: &'a str,
    state: &'static str,
    exit_code: Option<i32>,
    started: Option<String>,
}

fn rows<'a>(book: &'a Book, root: &Path, now: Option<u64>) -> Vec<Row<'a>> {
    book.watched
        .iter()
        .filter(|((path, _), _)| path == root)
        .map(|((_, id), kind)| {
            let run = book.runs.iter().find(|r| r.root == root && r.id == *id);
            let state = match run {
                None => "not run",
                Some(r) => match r.stamp.zip(now) {
                    None => "unknown",
                    Some((a, b)) if a != b => "changed since run",
                    _ if r.code == 0 => "passed",
                    _ => "failed",
                },
            };
            Row {
                kind,
                task: id,
                state,
                exit_code: run.map(|r| r.code),
                started: run.map(|r| r.started.to_rfc3339()),
            }
        })
        .collect()
}

pub(crate) fn show(ctx: &Context, args: &[String], proxy: &dyn ShellProxy) -> Result<()> {
    let root = find_project_root(&proxy.get_current_dir()?);
    let session = proxy.verification_book();
    let usage = "usage: pm verify [test|lint|build SOURCE:TASK | --json | --clear]";
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        [flag] if flag == "--clear" => {
            let mut book = session.lock();
            book.watched.retain(|(path, _), _| *path != root);
            book.runs.retain(|r| r.root != root);
            return Ok(());
        }
        [kind, id] => {
            ensure!(
                matches!(kind.as_str(), "test" | "lint" | "build")
                    && id
                        .split_once(':')
                        .is_some_and(|(s, t)| !s.is_empty() && !t.is_empty())
                    && !id.starts_with('-')
                    && !id.chars().any(char::is_control),
                "{usage}"
            );
            session
                .lock()
                .watched
                .insert((root.clone(), id.clone()), kind.clone());
            false
        }
        _ => anyhow::bail!("{usage}"),
    };
    let needs_stamp = session
        .lock()
        .runs
        .iter()
        .any(|r| r.root == root && r.stamp.is_some());
    let stamp = if needs_stamp {
        fingerprint(proxy, &root)
    } else {
        None
    };
    let output = {
        let book = session.lock();
        let records = rows(&book, &root, stamp);
        if json {
            serde_json::to_string(&records)?
        } else if records.is_empty() {
            "No verification tasks registered. Use pm verify test SOURCE:TASK, then run task SOURCE:TASK.".into()
        } else {
            let mut lines = vec![format!(
                "Session verification in {} (unfiltered task runs, file metadata)",
                root.display().to_string().escape_debug()
            )];
            for row in records {
                let last = match (row.exit_code, row.started) {
                    (Some(code), Some(time)) => format!(
                        " | last {} (exit {code}) at {time}",
                        if code == 0 { "success" } else { "failure" }
                    ),
                    _ => String::new(),
                };
                lines.push(format!("{}  {}  {}{last}", row.kind, row.task, row.state));
            }
            lines.join("\n")
        }
    };
    ctx.write_stdout(&output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestShellProxy;
    use dsh_types::ExitStatus;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn verification_does_not_claim_a_parent_module_as_checked() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("child");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("package.json"), "{}").unwrap();
        fs::write(dir.path().join("go.mod"), "module example").unwrap();
        let proxy = TestShellProxy {
            current_dir: root.clone(),
            ..Default::default()
        };
        let task =
            crate::task::TaskInfo::new("go", "test", "go test ./...", dir.path().to_str().unwrap())
                .into();
        proxy.verification.lock().watched.insert(
            (root.canonicalize().unwrap(), "go:test".into()),
            "test".into(),
        );
        let run = start(&proxy, &task, &[]).unwrap();
        assert!(run.1.stamp.is_none());
    }

    #[test]
    fn verification_rejects_incomplete_git_lists_even_on_success() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        let git = dir.path().join("git");
        fs::write(&git,"#!/bin/sh\nif [ \"$1\" = rev-parse ]; then echo abc; else echo 'warning: cannot read directory' >&2; fi\nexit 0\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
        let proxy = TestShellProxy {
            command_search_paths: vec![dir.path().to_owned()],
            ..Default::default()
        };
        assert!(fingerprint(&proxy, dir.path()).is_none());
    }

    #[test]
    fn verification_dispatch_error_leaves_previous_run_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut proxy = TestShellProxy {
            current_dir: dir.path().to_owned(),
            allow_dispatch: true,
            ..Default::default()
        };
        let task =
            crate::task::TaskInfo::new("npm", "test", "npm run test", dir.path().to_str().unwrap())
                .into();
        let pid = nix::unistd::getpid();
        let ctx = Context::new_safe(pid, pid, false);
        assert_eq!(
            crate::task::execute_task(&ctx, &task, &[], &mut proxy),
            ExitStatus::ExitedWith(0)
        );
        proxy.dispatch_error = Some("spawn refused".into());
        assert_eq!(
            crate::task::execute_task(&ctx, &task, &[], &mut proxy),
            ExitStatus::ExitedWith(1)
        );
        assert_eq!(proxy.verification.lock().runs[0].code, 0);
    }
}
