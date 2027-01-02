use super::ShellProxy;
use dsh_types::process_runtime::CommandRuntimeSnapshot;
use dsh_types::{Context, ExitStatus};
use skim::prelude::*;
use skim::{SkimItemReceiver, SkimItemSender};
use std::borrow::Cow;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

pub fn description() -> &'static str {
    "Interactively select files to stage with git add"
}

const GA_SKIM_BINDINGS: &[&str] = &[
    "enter:accept",
    "space:toggle+down",
    "tab:toggle+down",
    "btab:toggle+up",
];

#[derive(Debug, Clone)]
struct GitFileItem {
    path: PathBuf,
    root: PathBuf,
    display: String,
    index: usize,
    /// The one immutable runtime of this `ga` invocation, so the preview
    /// callback (which cannot reach the proxy) resolves the same `git` the
    /// shell would run, with exactly the exported child environment.
    runtime: CommandRuntimeSnapshot,
}

impl SkimItem for GitFileItem {
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.display)
    }

    fn output(&self) -> Cow<'_, str> {
        Cow::Owned(self.index.to_string())
    }

    fn preview(&self, _context: PreviewContext) -> ItemPreview {
        let output = self
            .runtime
            .std_command("git")
            .and_then(|mut command| {
                command
                    .args(["--literal-pathspecs", "diff", "--color=always", "--"])
                    .arg(self.root.join(&self.path))
                    .output()
                    .ok()
            })
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        ItemPreview::AnsiText(output)
    }
}

pub fn command(ctx: &Context, _argv: Vec<String>, proxy: &mut dyn ShellProxy) -> ExitStatus {
    // One immutable runtime for the whole interactive session: every `git`
    // below (including skim previews) resolves the same executable.
    let runtime = match proxy.command_runtime_snapshot() {
        Ok(runtime) => runtime,
        Err(e) => {
            ctx.write_stderr(&format!("ga: failed to snapshot runtime: {e}"))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };
    if !is_git_repository(&runtime) {
        ctx.write_stderr("ga: not a git repository").ok();
        return ExitStatus::ExitedWith(1);
    }

    let files = match get_git_status(&runtime) {
        Ok(f) => f,
        Err(e) => {
            ctx.write_stderr(&format!("ga: failed to get status: {}", e))
                .ok();
            return ExitStatus::ExitedWith(1);
        }
    };

    if files.is_empty() {
        return ExitStatus::ExitedWith(0);
    }

    // Prepare items with index
    let skim_items: Vec<Arc<dyn SkimItem>> = files
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, mut f)| {
            f.index = i;
            Arc::new(f) as Arc<dyn SkimItem>
        })
        .collect();

    let options = match build_ga_skim_options() {
        Ok(o) => o,
        Err(e) => {
            let _ = ctx.write_stderr(&format!("ga: {}", e));
            return ExitStatus::ExitedWith(1);
        }
    };

    let (tx_item, rx_item): (SkimItemSender, SkimItemReceiver) = unbounded();

    // item is already Arc<dyn SkimItem>, just wrap in vec
    for item in skim_items {
        let _ = tx_item.send(vec![item]);
    }
    drop(tx_item); // Close sender

    let selected = crate::skim_runner::run_skim_with(options, Some(rx_item))
        .map(|out| out.selected_items)
        .unwrap_or_default();

    if selected.is_empty() {
        return ExitStatus::ExitedWith(0);
    }

    let mut added_files = Vec::new();
    for item in selected {
        if let Ok(index) = item.output().parse::<usize>()
            && let Some(file) = files.get(index)
        {
            added_files.push(file.path.clone());
        }
    }

    if added_files.is_empty() {
        return ExitStatus::ExitedWith(0);
    }

    match stage_files(&runtime, &added_files) {
        Ok(output) => {
            if output.status.success() {
                ctx.write_stdout(&format!("Added {} files.", added_files.len()))
                    .ok();
                ExitStatus::ExitedWith(0)
            } else {
                let error = String::from_utf8_lossy(&output.stderr);
                ctx.write_stderr(&format!("ga: failed to add files: {}", error.trim()))
                    .ok();
                ExitStatus::ExitedWith(1)
            }
        }
        Err(e) => {
            ctx.write_stderr(&format!("ga: failed to execute git: {}", e))
                .ok();
            ExitStatus::ExitedWith(1)
        }
    }
}

fn stage_files(
    runtime: &CommandRuntimeSnapshot,
    paths: &[PathBuf],
) -> std::io::Result<std::process::Output> {
    // Keep cwd unchanged: relative GIT_DIR/GIT_WORK_TREE belong to the snapshot.
    let root = repository_root(runtime)?;
    runtime
        .std_command("git")
        .ok_or_else(|| std::io::Error::other("command not found: git"))?
        .args(["--literal-pathspecs", "add", "--"])
        .args(paths.iter().map(|path| root.join(path)))
        .output()
}

fn build_ga_skim_options() -> Result<SkimOptions, String> {
    SkimOptionsBuilder::default()
        .multi(true)
        .prompt("Git Add> ".to_string())
        .bind(
            GA_SKIM_BINDINGS
                .iter()
                .map(|s| s.to_string())
                .collect::<Vec<_>>(),
        )
        .preview("".to_string()) // Preview handled by ItemPreview
        // .preview_window("right:60%") // Disabled
        .build()
        .map_err(|e| format!("failed to build skim options: {}", e))
}

fn is_git_repository(runtime: &CommandRuntimeSnapshot) -> bool {
    runtime
        .std_command("git")
        .and_then(|mut command| {
            command
                .args(["rev-parse", "--git-dir"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()
        })
        .map(|status| status.success())
        .unwrap_or(false)
}

pub(crate) fn repository_root(runtime: &CommandRuntimeSnapshot) -> std::io::Result<PathBuf> {
    let output = runtime
        .std_command("git")
        .ok_or_else(|| std::io::Error::other("command not found: git"))?
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other("not a working tree"));
    }
    // Remove only Git's record terminator, not whitespace belonging to the path.
    let bytes = output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout);
    Ok(PathBuf::from(OsString::from_vec(bytes.to_vec())))
}

fn get_git_status(runtime: &CommandRuntimeSnapshot) -> Result<Vec<GitFileItem>, String> {
    let (root, paths) = status_paths(runtime, false)?;
    Ok(paths
        .into_iter()
        .enumerate()
        .map(|(index, (status, path))| GitFileItem {
            display: format!("{} {:?}", String::from_utf8_lossy(&status), path),
            path,
            root: root.clone(),
            index,
            runtime: runtime.clone(),
        })
        .collect())
}

type StatusPaths = (PathBuf, Vec<([u8; 2], PathBuf)>);

pub(crate) fn status_paths(
    runtime: &CommandRuntimeSnapshot,
    expand_untracked: bool,
) -> Result<StatusPaths, String> {
    let root = repository_root(runtime).map_err(|e| e.to_string())?;
    let mut command = runtime
        .std_command("git")
        .ok_or_else(|| "command not found: git".to_string())?;
    command.args(["status", "--porcelain=v1", "-z"]);
    if expand_untracked {
        command.arg("--untracked-files=all");
    }
    let output = command.output().map_err(|e| format!("{}", e))?;

    if !output.status.success() {
        return Err("git status failed".to_string());
    }

    let mut records = output.stdout.split(|byte| *byte == 0);
    let mut entries = Vec::new();
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        if record.len() < 4 || record[2] != b' ' {
            return Err("invalid git status record".into());
        }
        let path = PathBuf::from(OsString::from_vec(record[3..].to_vec()));
        // In -z format a rename/copy lists the destination first, then the source.
        if record[..2].iter().any(|b| matches!(b, b'R' | b'C')) {
            records
                .next()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| "missing rename source".to_string())?;
        }
        entries.push(([record[0], record[1]], path));
    }

    Ok((root, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use skim::binds::parse_key;

    #[test]
    fn ga_skim_options_enable_multi_select() {
        let options = build_ga_skim_options().expect("ga skim options should build");

        assert!(options.multi);
    }

    #[test]
    fn ga_skim_options_register_multi_select_bindings() {
        let options = build_ga_skim_options().expect("ga skim options should build");

        for key in ["space", "tab", "btab", "enter"] {
            let key_event = parse_key(key).expect("test key should parse");
            assert!(
                options.keymap.contains_key(&key_event),
                "expected binding for {key}"
            );
        }

        let space = parse_key("space").expect("space should parse");
        let space_actions = options.keymap.get(&space).expect("space should be bound");
        assert_eq!(format!("{space_actions:?}"), "[Toggle, Down(1)]");
    }

    #[test]
    fn ga_skim_bindings_use_lowercase_key_names() {
        for binding in GA_SKIM_BINDINGS {
            let (key, _) = binding
                .split_once(':')
                .expect("ga skim binding should include an action");
            assert_eq!(key, key.to_ascii_lowercase());
        }
    }
}

#[cfg(test)]
#[path = "ga/regression_tests.rs"]
mod regression_tests;
