//! Choose one argument without submitting the command being edited.
use crate::{
    blocks_ui::{Draft, clean},
    completion::{
        generators::process::ProcessGenerator,
        subprocess::{CollectStdoutOutcome, collect_stdout_outcome},
    },
    repl::{
        Repl,
        key_action::PickSource,
        state::{InteractiveAction, ReplControlFlow},
    },
    utils::skim::{Choice, choose},
};
use anyhow::{Result, ensure};
use dsh_builtin::{cdf::pick_file, shell_capabilities::ProcessEnvironmentCapability};
use dsh_types::{process_runtime::CommandRuntimeSnapshot, text::quote_shell_word};
use std::{os::unix::process::CommandExt, time::Duration};

pub(crate) fn handle(repl: &mut Repl<'_>, source: PickSource) -> Result<ReplControlFlow> {
    if !crate::terminal::terminal_control_enabled() {
        return Ok(ReplControlFlow::Continue);
    }
    let runtime = repl.shell.command_runtime_snapshot();
    if source == PickSource::OpenFile {
        let env = repl.shell.environment.read();
        let (visual, editor) = (env.get_var("VISUAL"), env.get_var("EDITOR"));
        return Ok(ReplControlFlow::RunInteractive(Box::new(move || {
            let runtime = runtime?;
            let Some(file) = pick_file(&runtime, "ef> ", "")? else {
                return Ok(None);
            };
            let path = runtime.current_dir().join(file);
            crate::utils::editor::launch_editor(
                &runtime,
                visual.as_deref(),
                editor.as_deref(),
                &path,
            )?;
            Ok(Some(InteractiveAction::FileOpened(path)))
        })));
    }

    let expected_input = repl.input.as_str().to_owned();
    let expected_cursor = repl.input.cursor();
    let draft = repl.state.logical_input(&expected_input).into_owned();
    let cursor = repl.state.multiline_buffer.chars().count() + expected_cursor;
    let aliases = repl
        .shell
        .environment
        .read()
        .variable_state
        .alias
        .keys()
        .cloned()
        .collect();
    if !Draft::new(draft, cursor, aliases).accepts_argument() {
        return Ok(ReplControlFlow::Continue);
    }
    Ok(ReplControlFlow::RunInteractive(Box::new(move || {
        let Some(value) = select(source, &runtime?)? else {
            return Ok(None);
        };
        ensure!(clean(&value), "cannot insert control characters");
        Ok(Some(InteractiveAction::ReplaceRange {
            expected_input,
            expected_cursor,
            start: expected_cursor,
            end: expected_cursor,
            text: quote_shell_word(&value),
        }))
    })))
}

fn select(source: PickSource, runtime: &CommandRuntimeSnapshot) -> Result<Option<String>> {
    let values = match source {
        PickSource::File => {
            return Ok(pick_file(runtime, "pick> ", "")?.map(|name| {
                if name.starts_with('-') {
                    format!("./{name}")
                } else {
                    name
                }
            }));
        }
        PickSource::Pid => {
            let processes = ProcessGenerator::new().generate_candidates("")?;
            choose(
                processes
                    .into_iter()
                    .filter(|p| p.text != "0")
                    .map(|p| Choice {
                        label: format!("{}  {}", p.text, p.description.unwrap_or_default()),
                        value: p.text,
                    }),
                "",
                false,
            )?
        }
        PickSource::Branch => external(
            runtime,
            "git",
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=2)%09%(objectname:short)",
                "refs/heads/",
            ],
        )?,
        PickSource::Container => external(
            runtime,
            "docker",
            &["ps", "--format", "{{.Names}}\t{{.Image}}\t{{.Status}}"],
        )?,
        PickSource::OpenFile => unreachable!("editor handled separately"),
    };
    Ok(values.into_iter().next())
}

fn external(runtime: &CommandRuntimeSnapshot, program: &str, args: &[&str]) -> Result<Vec<String>> {
    let mut cmd = runtime
        .std_command(program)
        .ok_or_else(|| anyhow::anyhow!("command not found: {program}"))?;
    cmd.args(args).process_group(0);
    let stdout = match collect_stdout_outcome(cmd, Duration::from_secs(5))? {
        CollectStdoutOutcome::Completed(stdout) => stdout,
        CollectStdoutOutcome::NonZeroExit { status } => {
            anyhow::bail!("{program} failed ({status})")
        }
        CollectStdoutOutcome::TimedOut { .. } => anyhow::bail!("{program} timed out"),
        CollectStdoutOutcome::OutputLimitExceeded { .. } => {
            anyhow::bail!("{program} output too large")
        }
    };
    let choices = stdout.lines().filter_map(|line| {
        let (value, _) = line.split_once('\t')?;
        if value.is_empty() || value.starts_with('-') {
            return None;
        }
        Some(Choice {
            label: line.replace('\t', "  "),
            value: value.into(),
        })
    });
    choose(choices, "", false)
}
