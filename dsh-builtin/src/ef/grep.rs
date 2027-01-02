//! Search with ripgrep. Keep filesystem paths separate from the picker display.
use super::{Editor, Target};
use crate::{ga, skim_runner};
use anyhow::{Context as _, Result, ensure};
use dsh_types::process_runtime::CommandRuntimeSnapshot;
use skim::prelude::*;
use std::{borrow::Cow, io::Read, path::PathBuf, process::Stdio};

struct Row {
    path: PathBuf,
    number: u32,
    text: String,
    matched: bool,
}

struct Hit {
    index: usize,
    label: String,
    preview: String,
}

impl SkimItem for Hit {
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.label)
    }
    fn output(&self) -> Cow<'_, str> {
        Cow::Owned(self.index.to_string())
    }
    fn preview(&self, _: PreviewContext) -> ItemPreview {
        ItemPreview::Text(self.preview.clone())
    }
}

fn rows(data: &[u8]) -> Result<Vec<Row>> {
    let mut rows = Vec::new();
    for record in data.split(|b| *b == b'\n').filter(|s| !s.is_empty()) {
        let event: serde_json::Value = serde_json::from_slice(record)?;
        let matched = event["type"] == "match";
        if !matched && event["type"] != "context" {
            continue;
        }
        let d = &event["data"];
        let Some(path) = d["path"]["text"].as_str() else {
            continue;
        };
        let number = u32::try_from(
            d["line_number"]
                .as_u64()
                .context("missing rg line number")?,
        )?;
        let text = d["lines"]["text"]
            .as_str()
            .unwrap_or("[non-UTF-8]")
            .trim_end()
            .chars()
            .take(300)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        rows.push(Row {
            path: path.into(),
            number,
            text,
            matched,
        });
    }
    Ok(rows)
}

pub(super) fn select(
    runtime: &CommandRuntimeSnapshot,
    pattern: &str,
    changed: bool,
    editor: Editor,
) -> Result<Option<Target>> {
    let mut cmd = runtime.std_command("rg").context("command not found: rg")?;
    cmd.args([
        "--no-config",
        "--json",
        "--line-number",
        "-C2",
        "-e",
        pattern,
        "--",
    ]);
    let mut root = runtime.current_dir().to_path_buf();
    if changed {
        let (repo, changes) = ga::status_paths(runtime, true).map_err(anyhow::Error::msg)?;
        root = repo;
        let files: Vec<_> = changes
            .into_iter()
            .map(|(_, p)| root.join(p))
            .filter(|p| p.is_file())
            .collect();
        if files.is_empty() {
            return Ok(None);
        }
        cmd.args(files);
    } else {
        cmd.arg(".");
    }
    // Bound memory even for broad patterns or minified files.
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut child = cmd
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start rg")?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut data);
    if read.is_err() || data.len() as u64 > LIMIT {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    ensure!(
        data.len() as u64 <= LIMIT,
        "too many results, narrow the pattern"
    );
    if status.code() == Some(1) {
        return Ok(None);
    }
    ensure!(status.success(), "rg failed ({status})");
    let rows = rows(&data)?;
    let hits = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.matched)
        .map(|(index, row)| {
            let path = row.path.strip_prefix(&root).unwrap_or(&row.path);
            let label = format!(
                "{}:{}  {}",
                path.display().to_string().escape_debug(),
                row.number,
                row.text
            );
            let preview = rows[index.saturating_sub(2)..]
                .iter()
                .take(index.min(2) + 3)
                .filter(|r| r.path == row.path && r.number.abs_diff(row.number) <= 2)
                .map(|r| {
                    format!(
                        "{} {:5}  {}\n",
                        if r.number == row.number { ">" } else { " " },
                        r.number,
                        r.text
                    )
                })
                .collect();
            Hit {
                index,
                label,
                preview,
            }
        });
    if !rows.iter().any(|r| r.matched) {
        return Ok(None);
    }
    let Some(selected) = skim_runner::pick_with_preview(hits, "ef> ", "", true)? else {
        return Ok(None);
    };
    let row = &rows[selected.parse::<usize>()?];
    Ok(Some(Target {
        editor,
        path: root.join(&row.path),
        line: Some(row.number),
    }))
}
