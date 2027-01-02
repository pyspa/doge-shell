//! Recall one editable command per working directory from normal shell history.
use crate::{
    blocks_ui::clean,
    history::{Entry, History, HistoryQuery, is_command_history_input},
    shell::Shell,
    utils::skim::{Choice, choose_with_prompt},
};
use anyhow::{Result, ensure};
use dsh_builtin::{ShellProxy, resume::USAGE};
use dsh_types::Context;
use std::{collections::HashSet, path::Path};

#[derive(Debug)]
pub(crate) struct Target {
    pub cwd: String,
    pub command: String,
    status: i32,
}

impl Target {
    fn label(&self) -> String {
        format!("{}  [{}]  {}", self.cwd, self.status, self.command)
    }

    pub fn is_current(&self) -> bool {
        std::env::current_dir().is_ok_and(|path| path == Path::new(&self.cwd))
    }
}

pub(crate) fn enter(shell: &mut Shell, cwd: &str) -> Result<()> {
    if std::env::current_dir().ok().as_deref() != Some(Path::new(cwd)) {
        shell.changepwd(cwd)?;
        ensure!(
            std::env::current_dir()? == Path::new(cwd),
            "working directory changed during navigation"
        );
    }
    Ok(())
}

fn recent(entries: Vec<Entry>) -> Vec<Target> {
    let mut seen = HashSet::new();
    entries
        .into_iter()
        .filter_map(|entry| {
            let cwd = entry.cwd?;
            let status = entry.exit_code?;
            let command = entry.entry;
            if dsh_builtin::resume::is_navigation(&command)
                || !clean(&command)
                || !clean(&cwd)
                || !is_command_history_input(&command)
                || !Path::new(&cwd).is_absolute()
                || !seen.insert(cwd.clone())
                || !Path::new(&cwd).is_dir()
            {
                return None;
            }
            Some(Target {
                cwd,
                command,
                status,
            })
        })
        .collect()
}

pub(crate) fn targets(shell: &Shell) -> Result<Vec<Target>> {
    let query = HistoryQuery {
        limit: Some(5000),
        ..Default::default()
    };
    let entries = if let Some(history) = &shell.cmd_history {
        history.lock().search_all_entries(&query)?
    } else if shell.allow_saved_history_query {
        History::open_saved()?.search_all_entries(&query)?
    } else {
        Vec::new()
    };
    Ok(recent(entries))
}

pub(crate) fn select(mut targets: Vec<Target>, query: &str) -> Result<Option<Target>> {
    ensure!(
        crate::terminal::terminal_control_enabled(),
        "terminal unavailable"
    );
    ensure!(!targets.is_empty(), "no recent working directories");
    let choices = targets.iter().enumerate().map(|(index, target)| Choice {
        label: target.label(),
        value: index.to_string(),
    });
    let Some(index) = choose_with_prompt(choices, query, false, "resume> ")?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    let index = index.parse::<usize>()?;
    ensure!(index < targets.len(), "invalid selection");
    Ok(Some(targets.swap_remove(index)))
}

pub(super) fn execute(shell: &mut Shell, ctx: &Context, args: &[String]) -> Result<()> {
    let mut list = false;
    let mut cd = false;
    let mut positional = false;
    let mut query = None;
    for arg in args {
        if !positional && arg.starts_with('-') {
            match arg.as_str() {
                "-h" | "--help" => return ctx.write_stdout(USAGE),
                "--list" if !list && !cd => list = true,
                "--cd" if !list && !cd => cd = true,
                "--" => positional = true,
                _ => anyhow::bail!(USAGE),
            }
        } else {
            ensure!(query.replace(arg.as_str()).is_none(), USAGE);
        }
    }
    let query = query.unwrap_or_default();
    if list {
        let needle = query.to_lowercase();
        for target in targets(shell)? {
            let label = target.label();
            if label.to_lowercase().contains(&needle) {
                ctx.write_stdout(&label)?;
            }
        }
        return Ok(());
    }
    ensure!(
        ctx.interactive && ctx.foreground,
        "resume requires an interactive foreground shell"
    );
    if let Some(target) = select(targets(shell)?, query)? {
        enter(shell, &target.cwd)?;
        shell.resume_draft = (!cd).then_some(target);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_skips_navigation_but_keeps_inspection_commands() {
        let dir = tempfile::tempdir().unwrap();
        let row = |cmd: &str| Entry {
            entry: cmd.into(),
            when: 1,
            count: 1,
            cwd: Some(dir.path().to_str().unwrap().into()),
            exit_code: Some(0),
            context: None,
            session_id: None,
            hostname: None,
            duration_ms: None,
        };
        for cmd in [
            "pj B",
            "pm jump B",
            "pm work B",
            "gwt --switch",
            "gwt -b test",
        ] {
            assert_eq!(
                recent(vec![row(cmd), row("cargo test")])[0].command,
                "cargo test",
                "{cmd}"
            );
        }
        for cmd in [
            "pm status",
            "gwt --switch --json",
            "gwt --json --switch",
            "gwt -bn test",
        ] {
            assert_eq!(recent(vec![row(cmd), row("cargo test")])[0].command, cmd);
        }
    }
}
