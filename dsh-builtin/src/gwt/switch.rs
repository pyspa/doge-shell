//! Select live Git worktrees using only local registration and session metadata.
use super::*;
use crate::shell_capabilities::CommandActivity;
use anyhow::{Context as _, ensure};
use dsh_types::command_block::WorktreeIdentity;
use serde::Serialize;
use std::io::Read;

#[derive(Debug, Serialize)]
struct Target {
    path: PathBuf,
    branch: Option<String>,
    head: String,
    current: bool,
    last_command: Option<String>,
    exit_code: Option<i32>,
    #[serde(skip)]
    marker: WorktreeIdentity,
}

fn registrations(proxy: &mut dyn ShellProxy) -> anyhow::Result<Vec<Target>> {
    let output = crate::runtime_spawn::runtime_command(proxy, "git")?
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()?;
    ensure!(output.status.success(), "cannot list worktrees");
    let info = crate::runtime_spawn::runtime_command(proxy, "git")?
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()?;
    ensure!(info.status.success(), "cannot resolve common Git directory");
    let common = Path::new(std::str::from_utf8(
        info.stdout
            .strip_suffix(b"\n")
            .context("missing Git directory")?,
    )?);
    ensure!(common.is_absolute(), "relative common Git directory");
    parse(&output.stdout, &common.canonicalize()?)
}

fn read_record(file: &Path) -> Option<String> {
    const LIMIT: u64 = 1 << 20;
    let meta = file.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(file)
        .ok()?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > LIMIT {
        return None;
    }
    text.truncate(text.trim_end_matches(['\r', '\n']).len());
    (!text.is_empty()).then_some(text)
}

fn pointer(dir: &Path, name: &str, prefix: &str) -> Option<PathBuf> {
    let text = read_record(&dir.join(name))?;
    dir.join(text.strip_prefix(prefix)?).canonicalize().ok()
}

// A stale registration may now point at a completely unrelated repository.
// Check both directions, including relative gitfiles, before listing or moving.
fn registration_matches(root: &Path, common: &Path, main: bool) -> bool {
    let marker = root.join(".git");
    let admin = if marker.is_dir() {
        marker.clone()
    } else if let Some(dir) = pointer(root, ".git", "gitdir: ") {
        dir
    } else {
        return false;
    };
    if main {
        if admin != common {
            return false;
        }
    } else if admin.parent() != Some(common.join("worktrees").as_path())
        || pointer(&admin, "commondir", "").as_deref() != Some(common)
        || pointer(&admin, "gitdir", "").as_deref() != Some(marker.as_path())
    {
        return false;
    }
    // Git resolves HEAD in the porcelain output. With reftable the file
    // itself contains only a compatibility placeholder.
    admin.join("HEAD").is_file()
}

fn parse(bytes: &[u8], common: &Path) -> anyhow::Result<Vec<Target>> {
    let mut targets = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut fields = bytes.split(|b| *b == 0);
    let mut first_record = true;
    while let Some(first) = fields.next() {
        if first.is_empty() {
            continue;
        }
        let main = std::mem::take(&mut first_record);
        let raw = first
            .strip_prefix(b"worktree ")
            .context("invalid worktree record")?;
        let mut branch = None;
        let mut head = None;
        let mut skip = false;
        let mut detached = false;
        for field in fields.by_ref().take_while(|f| !f.is_empty()) {
            if field == b"bare" || field == b"prunable" || field.starts_with(b"prunable ") {
                skip = true;
            } else if field == b"detached" {
                detached = true;
            } else if let Some(name) = field.strip_prefix(b"branch refs/heads/") {
                branch = Some(std::str::from_utf8(name)?.to_owned());
            } else if let Some(hash) = field.strip_prefix(b"HEAD ") {
                head = Some(std::str::from_utf8(hash)?.to_owned());
            }
        }
        if skip {
            continue;
        }
        let head = head.context("missing worktree HEAD")?;
        ensure!(
            branch.is_some() != detached
                && head.bytes().all(|b| b.is_ascii_hexdigit())
                && !head.is_empty(),
            "invalid worktree HEAD"
        );
        let path = Path::new(std::str::from_utf8(raw)?);
        ensure!(path.is_absolute(), "relative worktree path");
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        let Some(marker) = WorktreeIdentity::at_root(&path) else {
            continue;
        };
        if !registration_matches(&path, common, main) {
            continue;
        }
        ensure!(seen.insert(path.clone()), "ambiguous worktree registration");
        targets.push(Target {
            path,
            branch,
            head,
            current: false,
            last_command: None,
            exit_code: None,
            marker,
        });
    }
    Ok(targets)
}

fn root_of(cwd: &Path) -> Option<PathBuf> {
    let path = cwd.canonicalize().ok()?;
    path.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_owned)
}

fn associate(rows: &mut [Target], cwd: &Path, history: Vec<CommandActivity>) {
    if let Some(root) = root_of(cwd) {
        for row in rows.iter_mut() {
            row.current = row.path == root;
        }
    }
    for entry in history {
        let dir = Path::new(&entry.cwd);
        if let Some(row) = rows.iter_mut().find(|t| {
            dir.starts_with(&t.path) && t.exit_code.is_none() && t.marker == entry.worktree
        }) {
            let clean = dsh_types::safety_policy::redact_sensitive_text(&entry.command);
            row.last_command = Some(dsh_types::text::clamp_chars(&clean, 160));
            row.exit_code = Some(entry.exit_code);
        }
    }
}

struct Choice(usize, String);
impl SkimItem for Choice {
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.1)
    }
    fn output(&self) -> Cow<'_, str> {
        Cow::Owned(self.0.to_string())
    }
}

fn choose(rows: &[Target]) -> anyhow::Result<Option<usize>> {
    let options = SkimOptionsBuilder::default()
        .prompt("Switch worktree> ".to_string())
        .build()
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let (tx, rx): (SkimItemSender, SkimItemReceiver) = unbounded();
    for (index, row) in rows.iter().enumerate() {
        let name = row
            .branch
            .clone()
            .unwrap_or_else(|| format!("detached {}", &row.head[..row.head.len().min(10)]));
        let status = match row.exit_code {
            Some(0) => "ok".into(),
            Some(n) => format!("failed {n}"),
            None => "no record".into(),
        };
        let mark = if row.current { "*" } else { " " };
        let text = format!(
            "{mark} {name}  {status}  {}  {}",
            row.last_command.as_deref().unwrap_or(""),
            row.path.display()
        );
        tx.send(vec![Arc::new(Choice(
            index,
            text.escape_debug().to_string(),
        ))])
        .map_err(|_| anyhow::anyhow!("picker unavailable"))?;
    }
    drop(tx);
    let picked =
        crate::skim_runner::run_skim_with(options, Some(rx)).context("picker unavailable")?;
    if picked.is_abort {
        return Ok(None);
    }
    picked
        .selected_items
        .first()
        .map(|item| item.output().parse().context("invalid worktree selection"))
        .transpose()
}

pub(super) fn run(ctx: &Context, proxy: &mut dyn ShellProxy, json: bool) -> anyhow::Result<()> {
    ensure!(
        json || (ctx.interactive && ctx.foreground),
        "--switch needs an interactive foreground shell; use --switch --json to list"
    );
    let mut rows = registrations(proxy)?;
    associate(
        &mut rows,
        &proxy.get_current_dir()?,
        proxy.command_block_activity(),
    );
    if json {
        ctx.write_stdout(&serde_json::to_string(&rows)?)?;
        return Ok(());
    }
    ensure!(!rows.is_empty(), "no available worktrees");
    let Some(index) = choose(&rows)? else {
        return Ok(());
    };
    let selected = rows.get(index).context("invalid selection")?;
    ensure!(
        registrations(proxy)?.iter().any(|t| t.path == selected.path
            && t.marker == selected.marker
            && t.branch == selected.branch
            && t.head == selected.head),
        "worktree changed; select again"
    );
    proxy.changepwd(selected.path.to_str().context("non-UTF-8 worktree path")?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_keeps_literal_paths_and_matches_only_current_incarnation() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let linked = root.join("space\n日本");
        let sub = linked.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let common = root.join(".git");
        let admin = common.join("worktrees/example");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(common.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(admin.join("HEAD"), "abc\n").unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            admin.join("gitdir"),
            format!("{}\n", linked.join(".git").display()),
        )
        .unwrap();
        std::fs::write(linked.join(".git"), "gitdir: ../.git/worktrees/example\n").unwrap();
        let raw = format!(
            "worktree {}\0HEAD abc\0branch refs/heads/main\0\0worktree {}\0HEAD abc\0detached\0\0worktree /gone\0prunable gitdir missing\0\0",
            root.display(),
            linked.display()
        );
        let mut rows = parse(raw.as_bytes(), &common).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].branch.as_deref(), Some("main"));
        assert_eq!(rows[1].path, linked);
        assert!(rows[1].branch.is_none());
        let entry = |worktree| CommandActivity {
            cwd: sub.to_str().unwrap().into(),
            command: "cargo test".into(),
            worktree,
            exit_code: 101,
        };
        let older = tempfile::tempdir().unwrap();
        std::fs::create_dir(older.path().join(".git")).unwrap();
        let other = WorktreeIdentity::at_root(older.path()).unwrap();
        associate(&mut rows, &sub, vec![entry(other)]);
        assert_eq!(rows[1].exit_code, None);
        let actual = rows[1].marker;
        associate(&mut rows, &sub, vec![entry(actual)]);
        assert!(rows[1].current);
        assert_eq!(rows[1].exit_code, Some(101));
        assert_eq!(rows[0].exit_code, None);

        // Reftable stores a compatibility placeholder in HEAD.
        for dir in [&common, &admin] {
            std::fs::write(dir.join("HEAD"), "ref: refs/heads/.invalid\n").unwrap();
        }
        assert_eq!(parse(raw.as_bytes(), &common).unwrap().len(), 2);
        let duplicate = format!("{raw}worktree {}\0HEAD abc\0detached\0\0", linked.display());
        assert!(parse(duplicate.as_bytes(), &common).is_err());
        std::fs::write(admin.join("gitdir"), "another/.git").unwrap();
        assert_eq!(parse(raw.as_bytes(), &common).unwrap().len(), 1);
        std::fs::remove_file(linked.join(".git")).unwrap();
        std::fs::create_dir(linked.join(".git")).unwrap();
        std::fs::write(linked.join(".git/HEAD"), "abc").unwrap();
        assert_eq!(parse(raw.as_bytes(), &common).unwrap().len(), 1);
    }
}
