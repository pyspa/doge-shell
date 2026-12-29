//! Local Cargo and pytest failures. Selecting a rerun only replaces the editor draft.
mod pytest;

use super::model::{BrowserAction, BrowserOutcome};
use crossterm::event::KeyCode;
use dsh_types::command_block::CommandBlock;
use dsh_types::quick_fix::{rust_log, rust_test_failures};
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Style},
    widgets::{List, ListState, Paragraph, Wrap},
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct Entry {
    label: String,
    command: Option<String>,
    source: Option<(PathBuf, u32, u32)>,
}

pub(super) struct Failures {
    runner: &'static str,
    entries: Vec<Entry>,
    index: usize,
}

fn location(raw: &str, root: &Path) -> Option<(PathBuf, u32, u32)> {
    let (path, col) = raw.trim_end_matches(':').rsplit_once(':')?;
    let (path, line) = path.rsplit_once(':')?;
    let (line, col) = (line.parse().ok()?, col.parse().ok()?);
    if line == 0 || col == 0 || !path.ends_with(".rs") || path.chars().any(char::is_control) {
        return None;
    }
    let file = root.join(path).canonicalize().ok()?;
    (file.starts_with(root) && file.is_file() && file.extension()? == "rs")
        .then_some((file, line, col))
}

fn panics(log: &str) -> HashMap<&str, Option<&str>> {
    let mut result = HashMap::new();
    for line in log.lines() {
        let Some((name, rest)) = line
            .strip_prefix("thread '")
            .and_then(|s| s.split_once('\''))
        else {
            continue;
        };
        let Some((id, loc)) = rest.split_once(" panicked at ") else {
            continue;
        };
        if !id.is_empty()
            && !id
                .strip_prefix(" (")
                .and_then(|s| s.strip_suffix(')'))
                .is_some_and(|s| s.parse::<u64>().is_ok())
        {
            continue;
        }
        result
            .entry(name)
            .and_modify(|v| *v = None)
            .or_insert(Some(loc));
    }
    result
}

impl Failures {
    pub fn new(block: &CommandBlock, root: &Path) -> Result<Self, &'static str> {
        if block.cwd.as_deref().map(Path::new) != Some(root) {
            return Err("Different or unknown working directory");
        }
        if block.worktree.is_some() && block.worktree != crate::git_context::worktree_identity(root)
        {
            return Err("Different or unavailable Git worktree");
        }
        let mut words = block.command.split_ascii_whitespace();
        if matches!(
            words.clone().next(),
            Some("pytest" | "python" | "python3" | "uv")
        ) {
            return Ok(Self {
                runner: "pytest",
                entries: pytest::entries(block, root)?,
                index: 0,
            });
        }
        if block.exit_code != 101
            || words.next() != Some("cargo")
            || !matches!(words.next(), Some("test" | "build" | "check" | "clippy"))
        {
            return Err("Expected a failed Cargo or pytest command");
        }
        let log = rust_log(block)?;
        let mut entries = Vec::new();
        if log.contains("could not compile") && !log.contains("test result:") {
            // A later command or a different manifest can change the base
            // directory of a relative diagnostic.
            if block.command.contains(['\r', '\n'])
                || !words.all(|word| {
                    matches!(
                        word,
                        "--lib"
                            | "--workspace"
                            | "--all-targets"
                            | "--locked"
                            | "--offline"
                            | "--release"
                            | "--all-features"
                            | "--no-default-features"
                            | "-p"
                            | "--package"
                    ) || (!word.starts_with('-')
                        && word
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
                })
            {
                return Err("Expected a simple Cargo command in this directory");
            }
            let mut lines = log.lines().map(str::trim).peekable();
            while let Some(message) = lines.next() {
                if (message.starts_with("error:") || message.starts_with("error[E"))
                    && let Some(raw) = lines.peek().and_then(|s| s.strip_prefix("--> "))
                    && let Some(source) = location(raw, root)
                {
                    entries.push(Entry {
                        label: message.into(),
                        command: None,
                        source: Some(source),
                    });
                }
            }
            if entries.is_empty() {
                return Err("No local Rust compiler location found");
            }
        } else {
            let sites = panics(&log);
            for test in rust_test_failures(block, Some(root))? {
                let source = sites
                    .get(test.name.as_str())
                    .copied()
                    .flatten()
                    .and_then(|s| location(s, root));
                entries.push(Entry {
                    label: test.name,
                    command: Some(test.fix.replacement),
                    source,
                });
            }
        }
        Ok(Self {
            runner: "Rust",
            entries,
            index: 0,
        })
    }

    pub fn key(&mut self, key: KeyCode) -> BrowserAction {
        use KeyCode::*;
        let entry = &self.entries[self.index];
        match key {
            Enter if let Some(cmd) = &entry.command => {
                return BrowserAction::Finish(BrowserOutcome::Insert(cmd.clone()));
            }
            Char('o') if let Some((file, line, col)) = &entry.source => {
                return BrowserAction::Finish(BrowserOutcome::OpenSource(
                    file.clone(),
                    *line,
                    *col,
                ));
            }
            Up | Char('k') => self.index = self.index.saturating_sub(1),
            Down | Char('j') => self.index = (self.index + 1).min(self.entries.len() - 1),
            Home => self.index = 0,
            End => self.index = self.entries.len() - 1,
            _ => return BrowserAction::Noop,
        }
        BrowserAction::Redraw
    }

    pub fn draw(&self, frame: &mut Frame) {
        let rows = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(frame.area());
        let title = format!(
            "{} failures  {}/{}   ↑↓ select  Esc back",
            self.runner,
            self.index + 1,
            self.entries.len()
        );
        frame.render_widget(
            Paragraph::new(title).style(Style::default().fg(Color::Cyan)),
            rows[0],
        );
        let list = List::new(self.entries.iter().map(|e| e.label.as_str()))
            .highlight_symbol("› ")
            .highlight_style(Style::default().bg(Color::DarkGray));
        let mut state = ListState::default().with_selected(Some(self.index));
        frame.render_stateful_widget(list, rows[1], &mut state);
        let entry = &self.entries[self.index];
        let mut preview = entry.command.clone().unwrap_or_default();
        let mut hint = String::new();
        if entry.command.is_some() {
            hint.push_str("Enter insert rerun   ");
        }
        if let Some((path, line, col)) = &entry.source {
            preview.push_str(&format!(
                "\n{}:{line}:{col}",
                path.display().to_string().escape_debug()
            ));
            hint.push_str("o open source");
        }
        frame.render_widget(Paragraph::new(preview).wrap(Wrap { trim: false }), rows[2]);
        frame.render_widget(
            Paragraph::new(hint).style(Style::default().fg(Color::Yellow)),
            rows[3],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_open_known_local_rust_locations() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let child = root.join("lib");
        std::fs::create_dir(&child).unwrap();
        let file = root.join("a b.rs");
        std::fs::write(&file, "").unwrap();
        assert!(location("../a b.rs:2:4", &child).is_none());
        assert!(location("a b.rs:0:4", &root).is_none());
        assert!(location("missing.rs:1:4", &root).is_none());
        let mut run = CommandBlock::new(
            "cargo check".into(),
            Some(root.display().to_string()),
            101,
            0,
            &[],
            None,
        );
        run.stderr = "error[E0001]: bad\n  --> a b.rs:2:4\nerror: could not compile".into();
        assert!(Failures::new(&run, &child).is_err());
        let mut view = Failures::new(&run, &root).unwrap();
        assert_eq!(view.key(KeyCode::Enter), BrowserAction::Noop);
        assert_eq!(
            view.key(KeyCode::Char('o')),
            BrowserAction::Finish(BrowserOutcome::OpenSource(file, 2, 4))
        );
        for command in [
            "cargo check && cd ../other && cargo check",
            "cargo build\ncargo check",
            "cargo check --manifest-path ../other/Cargo.toml",
        ] {
            run.command = command.into();
            assert!(Failures::new(&run, &root).is_err(), "{command}");
        }
        run.command = "cargo check".into();
        run.stderr.push_str("\n... (truncated)");
        assert!(Failures::new(&run, &root).is_err());
    }

    #[test]
    fn replaced_worktree_cannot_open_a_previous_diagnostic() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let marker = root.join(".git");
        let create = || {
            std::fs::create_dir(&marker).unwrap();
            std::fs::write(marker.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        };
        create();
        std::fs::write(root.join("lib.rs"), "").unwrap();
        let mut run = CommandBlock::new(
            "cargo check".into(),
            Some(root.display().to_string()),
            101,
            0,
            &[],
            None,
        );
        run.stderr = "error[E0001]: bad\n  --> lib.rs:2:4\nerror: could not compile".into();
        run.worktree = dsh_types::command_block::WorktreeIdentity::at_root(&root);
        assert!(run.worktree.is_some());
        assert!(Failures::new(&run, &root).is_ok());
        std::fs::rename(&marker, root.join("old")).unwrap();
        create();
        assert!(Failures::new(&run, &root).is_err());
        std::fs::rename(&marker, root.join("other")).unwrap();
        assert!(Failures::new(&run, &root).is_err());
    }

    #[test]
    fn repeated_panic_locations_are_ambiguous() {
        let text = "thread 'tests::one' (54) panicked at src/a.rs:2:4:";
        assert_eq!(panics(text)["tests::one"], Some("src/a.rs:2:4:"));
        assert_eq!(panics(&format!("{text}\n{text}"))["tests::one"], None);
    }
}
