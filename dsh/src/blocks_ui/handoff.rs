//! Compose a plain-text report from one comparison, entirely in memory.
use super::{inspect::wrapped_lines, model::BrowserAction};
use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dsh_builtin::block_diff::{Pair, review_changes};
use dsh_types::safety_policy::redact_sensitive_text;
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Style},
    widgets::Paragraph,
};

const TITLES: [&str; 4] = [
    "Steps to reproduce",
    "Expected result",
    "Actual result",
    "Open questions",
];
const LIMIT: usize = 4096;

pub(super) struct Handoff {
    fields: [String; 4],
    command: String,
    excerpts: Vec<(char, String)>,
    picking: Option<usize>,
    field: usize,
    cursor: Option<usize>,
    scroll: usize,
    confirm: bool,
    notice: String,
}

// Normalize untrusted text before insertion. Never generate fenced code.
fn clean(text: &str) -> String {
    let safe = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    let safe = redact_sensitive_text(&safe).replace('`', "′");
    dsh_types::text::clamp_chars(&safe, 512)
}

impl Handoff {
    pub fn new(pair: &Pair, tail: bool) -> Self {
        let summary = review_changes(pair, tail);
        let record = |index: usize| {
            let block = &pair[index].1;
            format!(
                "{} UTC, exit {}",
                DateTime::<Utc>::from(block.timestamp).format("%Y-%m-%d %H:%M:%S"),
                block.exit_code
            )
        };
        let window = if tail { "tail" } else { "head" };
        let scope = if summary.partial {
            "partial"
        } else {
            "captured"
        };
        Self {
            fields: [
                String::new(),
                record(0),
                format!(
                    "{}; {scope} {window} diff +{} -{} lines",
                    record(1),
                    summary.added,
                    summary.removed
                ),
                String::new(),
            ],
            command: pair[1].1.command.clone(),
            excerpts: summary.lines,
            picking: None,
            field: 0,
            cursor: None,
            scroll: 0,
            confirm: false,
            notice: String::new(),
        }
    }

    pub fn back(&mut self) -> bool {
        if self.confirm {
            self.confirm = false;
        } else if self.cursor.take().is_none() && self.picking.take().is_none() {
            return false;
        }
        true
    }

    fn text(&self) -> String {
        let mut lines = Vec::new();
        for (i, field) in self.fields.iter().enumerate() {
            lines.push(format!("{}. {}", i + 1, TITLES[i]));
            let mut value = field.clone();
            if i == self.field
                && let Some(pos) = self.cursor
            {
                value.insert(pos, '▏');
            }
            lines.push(value);
        }
        lines.join("\n")
    }

    fn append(&mut self, index: usize, value: String) {
        let field = &mut self.fields[index];
        if field.len() + value.len() + 1 > LIMIT {
            self.notice = "Section full".into();
            return;
        }
        self.field = index;
        if !field.is_empty() {
            field.push('\n');
        }
        field.push_str(&value);
        self.scroll = 0;
    }

    fn edit(&mut self, key: KeyEvent, mut pos: usize) {
        use KeyCode::*;
        let s = &mut self.fields[self.field];
        let left = s[..pos].char_indices().next_back().map_or(0, |(i, _)| i);
        let right = pos + s[pos..].chars().next().map_or(0, char::len_utf8);
        match key.code {
            Enter => {
                self.cursor = None;
                return;
            }
            Left => pos = left,
            Right => pos = right,
            Home => pos = 0,
            End => pos = s.len(),
            Backspace => {
                s.drain(left..pos);
                pos = left;
            }
            Delete => {
                s.drain(pos..right);
            }
            Char('u') if key.modifiers == KeyModifiers::CONTROL => {
                s.clear();
                pos = 0;
            }
            Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control()
                    && s.len() + c.len_utf8() <= LIMIT =>
            {
                s.insert(pos, c);
                pos += c.len_utf8();
            }
            _ => {}
        }
        self.cursor = Some(pos);
    }

    pub fn key(&mut self, key: KeyEvent) -> BrowserAction {
        use KeyCode::*;
        self.notice.clear();
        if let Some(pos) = self.cursor {
            self.edit(key, pos);
        } else if let Some(i) = self.picking {
            match key.code {
                Up => self.picking = Some(i.saturating_sub(1)),
                Down => self.picking = Some((i + 1).min(self.excerpts.len() - 1)),
                Enter => {
                    let (sign, line) = &self.excerpts[i];
                    self.append(if *sign == '-' { 1 } else { 2 }, clean(line));
                    self.picking = None;
                }
                _ => {}
            }
        } else if self.confirm {
            self.confirm = false;
            if key.code == Char('y') && key.modifiers.is_empty() {
                return BrowserAction::Copy(self.text());
            }
        } else {
            match key.code {
                Tab => self.field = (self.field + 1) % 4,
                BackTab => self.field = (self.field + 3) % 4,
                Char('e') => self.cursor = Some(self.fields[self.field].len()),
                Char('c') if self.fields[0].is_empty() => {
                    self.append(0, format!("Command · {}", clean(&self.command)))
                }
                Char('c') => self.notice = "Edit the steps or clear them first".into(),
                Char('x') if !self.excerpts.is_empty() => self.picking = Some(0),
                Char('x') => self.notice = "No changed lines in this window".into(),
                Char('m') => {
                    let paths = regex::Regex::new(r"/[^\s]+").unwrap();
                    for field in &mut self.fields {
                        *field = paths
                            .replace_all(&redact_sensitive_text(field), "[path]")
                            .into_owned();
                    }
                    self.notice =
                        "Masked common secrets and path tokens. Check for missed values.".into();
                }
                Char('y') if key.modifiers.is_empty() => self.confirm = true,
                Up => self.scroll = self.scroll.saturating_sub(1),
                Down => self.scroll = self.scroll.saturating_add(1),
                PageDown => self.scroll = self.scroll.saturating_add(10),
                PageUp => self.scroll = self.scroll.saturating_sub(10),
                _ => return BrowserAction::Noop,
            }
        }
        BrowserAction::Redraw
    }

    pub fn draw(&mut self, frame: &mut Frame, status: Option<&str>) {
        let area = frame.area();
        let [title, body, hint, warning] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let mut text = self.text();
        let mut label = format!(
            "Report preview · {} · Tab section  e edit  ↑↓ scroll",
            TITLES[self.field]
        );
        let mut keys = "c add command  x choose excerpt  m mask  y copy  Esc back";
        if let Some(i) = self.picking {
            text = clean(&self.excerpts[i].1);
            label = format!(
                "Excerpt {}/{} · not included yet",
                i + 1,
                self.excerpts.len()
            );
            keys = "↑↓ choose  Enter add  Esc cancel";
        } else if self.cursor.is_some() {
            label = format!("Editing {}", TITLES[self.field]);
            keys = "←→ move  Ctrl+U clear section  Enter finish";
        } else if self.confirm {
            keys = "Copy exactly this preview? y confirm  Esc cancel";
        }
        let lines = wrapped_lines(&text, body.width);
        let height = body.height as usize;
        let mut top = self.scroll.min(lines.len().saturating_sub(height));
        if self.picking.is_some() {
            top = 0;
        } else {
            if self.cursor.is_some()
                && let Some(i) = lines.iter().position(|line| line.to_string().contains('▏'))
            {
                top = top.min(i).max((i + 1).saturating_sub(height));
            }
            self.scroll = top;
        }
        frame.render_widget(
            Paragraph::new(label).style(Style::default().fg(Color::Cyan)),
            title,
        );
        frame.render_widget(Paragraph::new(lines).scroll((top as u16, 0)), body);
        frame.render_widget(
            Paragraph::new(keys).style(Style::default().fg(Color::Cyan)),
            hint,
        );
        let message = status.unwrap_or(if self.notice.is_empty() {
            "Local only · Check commands, paths and secrets before copying."
        } else {
            &self.notice
        });
        frame.render_widget(
            Paragraph::new(message).style(Style::default().fg(Color::Yellow)),
            warning,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_remove_control_sequences_and_mask_before_shortening() {
        let text = clean("tool --token do-not-copy\n\u{1b}[H");
        assert!(!text.contains("do-not-copy"));
        assert!(!text.contains(['\n', '\u{1b}']));
        assert!(!clean("X ```sh").contains('`'));
    }
}
