//! The foreground `lisp` builtin borrows the terminal while the shell's
//! EventStream and status line are paused by the normal command dispatcher.
use super::{
    render,
    terminal_state::{RawModePause, RawModeRestore},
};
use crate::completion::{self, CompletionSelection, framework::SkimCompletionFramework};
use crate::input::Input;
use crate::lisp::{LispEngine, Value, completion as lisp_completion};
use crate::process::{BuiltinProcess, Job, JobProcess};
use crate::shell::{
    Shell,
    authorize::{AuthorizationDecision, authorize_job},
    eval::publish_exit_status,
};
use crate::terminal::{renderer::TerminalRenderer, terminal_control_enabled};
use anyhow::{Result, ensure};
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal::{self, Clear, ClearType};
use crossterm::{cursor, queue};
use dsh_types::Context;
use std::io::Write;

/// Evaluate a single, already parsed form in the foreground prompt's shell.
/// Keep the original text for history. Notebook code blocks run in Bash.
pub(super) fn execute_form(
    shell: &mut Shell,
    ctx: &Context,
    input: &str,
    form: &Value,
) -> Result<i32> {
    if ctx.save_history {
        shell.record_command_input(input);
    }
    if shell.notebook_session.is_some() {
        let command = dsh_types::command_block::lisp_replay_command(input);
        shell.record_notebook_input(ctx, &command);
    }
    // Authorize the literal Lisp call without running shell expansions on it.
    let mut job = Job::new(input.to_owned(), shell.pgid);
    job.set_process(JobProcess::Builtin(BuiltinProcess::new(
        "lisp".into(),
        dsh_builtin::lisp::command,
        vec!["lisp".into(), input.into()],
    )));
    let result = match authorize_job(shell, &job, false) {
        Ok(AuthorizationDecision::Deny) => Ok(130),
        Err(err) => Err(err),
        Ok(AuthorizationDecision::Allow) => {
            let _pause = terminal_control_enabled().then(RawModePause::new);
            if let Err(err) = shell.exec_pre_exec_hooks(input) {
                tracing::debug!("Failed to execute pre-exec hooks: {err}");
            }
            let value = shell.lisp_engine.borrow().eval_form(form);
            let result = show_result(ctx, value);
            if let Err(err) =
                shell.exec_post_exec_hooks(input, result.as_ref().copied().unwrap_or(1))
            {
                tracing::debug!("Failed to execute post-exec hooks: {err}");
            }
            result
        }
    };
    publish_exit_status(shell, result.as_ref().copied().unwrap_or(1));
    result
}

fn show_result(ctx: &Context, result: Result<Value>) -> Result<i32> {
    match result {
        Ok(value) => {
            if value != Value::NIL {
                ctx.write_stdout(&value.to_string())?;
            }
            Ok(0)
        }
        Err(err) => {
            ctx.write_stderr(&format!("lisp: {err}"))?;
            Ok(1)
        }
    }
}

pub(crate) fn run(ctx: &Context, engine: &LispEngine) -> Result<()> {
    ensure!(terminal_control_enabled(), "terminal control is disabled");
    let mut source = String::new();
    loop {
        let prompt = if source.is_empty() {
            "lisp> "
        } else {
            "....> "
        };
        match read_line(prompt, &source, engine)? {
            Line::Eof => return Ok(()),
            Line::Cancel => {
                source.clear();
                continue;
            }
            Line::Submit(line) => {
                if source.is_empty() && line.trim() == ":quit" {
                    return Ok(());
                }
                source.push_str(&line);
                source.push('\n');
            }
        }

        // Parse the entire submission before evaluating any of its forms.
        // The reader knows which parentheses belong to strings and comments.
        let Some(result) = engine.run_interactive_program(&source).transpose() else {
            continue;
        };
        show_result(ctx, result)?;
        source.clear();
    }
}

enum Line {
    Submit(String),
    Cancel,
    Eof,
}

fn complete_symbol(
    input: &mut Input,
    prompt: &str,
    prefix: &str,
    engine: &LispEngine,
) -> Option<Event> {
    if input.as_str().trim().is_empty() {
        input.insert_str("  ");
        return None;
    }
    let offset = prefix.chars().count();
    let request = lisp_completion::request(
        engine,
        &format!("{prefix}{}", input.as_str()),
        offset + input.cursor(),
        offset,
        lisp_completion::Mode::Lisp,
    )?;
    let selection = completion::select_completion_items(
        request.items,
        Some(&request.query),
        prompt,
        input.as_str(),
        completion::default_completion_framework(),
    );
    let text = match selection {
        CompletionSelection::Selected(text) => text,
        CompletionSelection::Interactive(items, query) => {
            let _pause = RawModePause::new();
            SkimCompletionFramework::run_with_skim(items, query)?
        }
        CompletionSelection::Event(event) => return Some(event),
        CompletionSelection::Input(text) => {
            input.insert_str(&text);
            return None;
        }
        CompletionSelection::Cancelled | CompletionSelection::None => return None,
    };
    input.replace_range_chars(request.range.start, request.range.end, &text);
    None
}

fn read_line(prompt: &str, prefix: &str, engine: &LispEngine) -> Result<Line> {
    // Restore cooked mode before evaluating, including for (print ...) and (sh ...).
    let _restore = RawModeRestore::new();
    terminal::enable_raw_mode()?;
    let mut input = Input::new(Default::default());
    let mut out = TerminalRenderer::new();
    let mut columns = terminal::size()?.0 as usize;
    let mut row = 0;
    let mut pending = None;
    write!(out, "{prompt}")?;
    out.flush()?;

    let line = loop {
        match pending.take().map_or_else(event::read, Ok)? {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Enter => break Line::Submit(input.to_string()),
                    KeyCode::Char('c') if ctrl => break Line::Cancel,
                    KeyCode::Char('d') if ctrl && input.is_empty() => break Line::Eof,
                    KeyCode::Char('d') if ctrl => input.delete_char(),
                    KeyCode::Char(ch) if !ctrl => input.insert(ch),
                    KeyCode::Tab => pending = complete_symbol(&mut input, prompt, prefix, engine),
                    KeyCode::Left => input.move_by(-1),
                    KeyCode::Right => input.move_by(1),
                    KeyCode::Home => input.move_to_begin(),
                    KeyCode::End => input.move_to_end(),
                    KeyCode::Backspace => input.backspace(),
                    KeyCode::Delete => input.delete_char(),
                    _ => continue,
                }
            }
            Event::Paste(text) => {
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                input.insert_str(&text);
            }
            Event::Resize(width, _) => {
                columns = width as usize;
                row = input.cursor_pos(columns, prompt.len()).1;
            }
            _ => continue,
        }
        if row > 0 {
            queue!(out, cursor::MoveUp(row as u16))?;
        }
        queue!(
            out,
            cursor::MoveToColumn(prompt.len() as u16),
            Clear(ClearType::FromCursorDown)
        )?;
        input.print(&mut out, None);
        let position = input.cursor_pos(columns, prompt.len());
        row = position.1;
        let last_row = input.line_count(columns, prompt.len()) - 1;
        render::restore_cursor_position(&mut out, position, columns, last_row);
        out.flush()?;
    };

    let remaining = input.line_count(columns, prompt.len()) - 1 - row;
    if remaining > 0 {
        queue!(out, cursor::MoveDown(remaining as u16))?;
    }
    if matches!(line, Line::Cancel) {
        write!(out, "^C")?;
    }
    write!(out, "\r\n")?;
    out.flush()?;
    Ok(line)
}
