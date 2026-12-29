//! Read-only projection and substring filtering over one retained JSON stream.
use super::{
    model::{BrowserAction, OutputStream},
    values,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dsh_types::command_block::CommandBlock;
use ratatui::{
    Frame,
    layout::{Constraint, Layout},
    style::{Color, Style},
    widgets::{List, ListState, Paragraph, Wrap},
};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};

const INVALID: &str =
    "Expected a complete JSON object, object array or JSON Lines with unique keys";
type Row = BTreeMap<String, Cell>;

struct Cell {
    display: String,
    searchable: Option<String>,
}

fn parse_rows(raw: &str) -> Result<Vec<Row>, &'static str> {
    if raw.len() > 256 * 1024
        || raw.contains('\u{fffd}')
        || raw.lines().any(|line| line == "... (truncated)")
    {
        return Err("Incomplete JSON or over 256 KiB");
    }
    let objects = if raw.trim_start().starts_with('[') {
        serde_json::from_str::<Vec<&RawValue>>(raw)
            .map_err(|_| INVALID)?
            .into_iter()
            .map(RawValue::get)
            .collect::<Vec<_>>()
    } else if serde_json::from_str::<&RawValue>(raw).is_ok() {
        vec![raw]
    } else {
        raw.lines().filter(|s| !s.trim().is_empty()).collect()
    };
    if objects.len() > 4096 {
        return Err("JSON preview supports up to 4096 rows");
    }
    let mut rows = Vec::new();
    for object in objects {
        let mut row = Row::new();
        for (name, value) in values::object(object).map_err(|_| INVALID)? {
            if !values::clean(&name) || name.is_empty() || name.len() > 100 {
                return Err("Unsupported JSON column name");
            }
            // Preserve number tokens (including long IDs). Containers are
            // opaque, so a nested field can never match a top-level filter.
            let raw = value.get();
            let cell = match raw.as_bytes()[0] {
                b'{' => Cell {
                    display: "{…}".into(),
                    searchable: None,
                },
                b'[' => Cell {
                    display: "[…]".into(),
                    searchable: None,
                },
                b'"' => {
                    let text: String = serde_json::from_str(raw).map_err(|_| INVALID)?;
                    let display = text
                        .chars()
                        .flat_map(char::escape_debug)
                        .collect::<String>();
                    Cell {
                        display: format!("\"{display}\""),
                        searchable: Some(text.to_lowercase()),
                    }
                }
                _ => Cell {
                    display: raw.into(),
                    searchable: Some(raw.to_ascii_lowercase()),
                },
            };
            row.insert(name, cell);
        }
        rows.push(row);
    }
    Ok(rows)
}

pub(super) struct Preview {
    stream: &'static str,
    rows: Vec<Row>,
    columns: Vec<String>,
    selected: BTreeSet<usize>,
    column: usize,
    filter: Option<(usize, String)>,
    editing: Option<String>,
    matches: Vec<usize>,
    first: usize,
}

impl Preview {
    pub fn new(block: &CommandBlock, stream: OutputStream) -> Result<Self, &'static str> {
        let (stream, raw) = match stream {
            OutputStream::Stderr => ("stderr", &block.stderr),
            OutputStream::Both if block.stdout.is_empty() => ("stderr", &block.stderr),
            _ => ("stdout", &block.stdout),
        };
        let rows = parse_rows(raw)?;
        let columns: BTreeSet<_> = rows.iter().flat_map(|r| r.keys().cloned()).collect();
        if columns.is_empty() || columns.len() > 128 {
            return Err("Expected JSON with 1–128 columns (s switches streams)");
        }
        Ok(Self {
            stream,
            matches: (0..rows.len()).collect(),
            rows,
            columns: columns.into_iter().collect(),
            selected: BTreeSet::new(),
            column: 0,
            filter: None,
            editing: None,
            first: 0,
        })
    }

    fn query(&self) -> Option<(usize, &str)> {
        self.editing
            .as_deref()
            .map(|q| (self.column, q))
            .or_else(|| self.filter.as_ref().map(|(col, q)| (*col, q.as_str())))
            .filter(|(_, q)| !q.is_empty())
    }

    fn refresh(&mut self) {
        let query = self
            .query()
            .map(|(col, q)| (&self.columns[col], q.to_lowercase()));
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                query
                    .as_ref()
                    .is_none_or(|(key, q)| {
                        row.get(*key)
                            .and_then(|cell| cell.searchable.as_ref())
                            .is_some_and(|text| text.contains(q))
                    })
                    .then_some(i)
            })
            .collect();
        self.first = 0;
    }

    pub fn cancel_filter(&mut self) -> bool {
        if self.editing.take().is_none() {
            return false;
        }
        self.refresh();
        true
    }

    pub fn key(&mut self, key: KeyEvent) -> BrowserAction {
        use KeyCode::*;
        if let Some(text) = &mut self.editing {
            match key.code {
                Enter => {
                    self.filter = self
                        .editing
                        .take()
                        .filter(|s| !s.is_empty())
                        .map(|q| (self.column, q))
                }
                Backspace => {
                    text.pop();
                }
                Char('u') if key.modifiers == KeyModifiers::CONTROL => text.clear(),
                Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && !c.is_control()
                        && text.len() < 256 =>
                {
                    text.push(c)
                }
                _ => return BrowserAction::Noop,
            }
            self.refresh();
            return BrowserAction::Redraw;
        }
        let last = self.matches.len().saturating_sub(1);
        match key.code {
            Up | Char('k') => self.column = self.column.saturating_sub(1),
            Down | Char('j') => self.column = (self.column + 1).min(self.columns.len() - 1),
            Left => self.first = self.first.saturating_sub(1),
            Right => self.first = (self.first + 1).min(last),
            Home => self.first = 0,
            End => self.first = last,
            Char(' ') => {
                if !self.selected.remove(&self.column) {
                    self.selected.insert(self.column);
                }
            }
            Char('/') => {
                self.editing = Some(String::new());
                self.refresh();
            }
            Char('c') => {
                self.filter = None;
                self.selected.clear();
                self.refresh();
            }
            _ => return BrowserAction::Noop,
        }
        BrowserAction::Redraw
    }

    fn project(&self, index: usize) -> String {
        let row = &self.rows[index];
        let cells = self
            .columns
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected.is_empty() || self.selected.contains(i))
            .map(|(_, key)| {
                let val = row.get(key).map_or("—", |cell| cell.display.as_str());
                let val = dsh_types::text::clamp_chars(val, 256);
                format!("{key:?}: {val}")
            })
            .collect::<Vec<_>>();
        format!("#{}  {}", index + 1, cells.join("   "))
    }

    pub fn draw(&self, frame: &mut Frame) {
        let areas = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(frame.area());
        let panes = Layout::horizontal([Constraint::Percentage(28), Constraint::Percentage(72)])
            .split(areas[2]);
        let cyan = Style::default().fg(Color::Cyan);
        let count = self.matches.len();
        let title = format!(
            "JSON {} · {count}/{} rows · {} columns",
            self.stream,
            self.rows.len(),
            if self.selected.is_empty() {
                "all".into()
            } else {
                self.selected.len().to_string()
            }
        );
        frame.render_widget(Paragraph::new(title).style(cyan), areas[0]);
        let filter = self
            .query()
            .map(|(i, q)| format!("Where {:?} contains {q:?}", self.columns[i]))
            .unwrap_or_else(|| {
                if self.editing.is_some() {
                    format!("Where {:?} contains ▏", self.columns[self.column])
                } else {
                    format!("Column: {:?}", self.columns[self.column])
                }
            });
        frame.render_widget(Paragraph::new(filter), areas[1]);
        let fields = List::new(self.columns.iter().enumerate().map(|(i, col)| {
            let mark = if self.selected.contains(&i) {
                "✓"
            } else {
                " "
            };
            format!("{mark} {col}")
        }))
        .highlight_style(Style::default().bg(Color::DarkGray));
        frame.render_stateful_widget(
            fields,
            panes[0],
            &mut ListState::default().with_selected(Some(self.column)),
        );
        let rows = self
            .matches
            .iter()
            .skip(self.first)
            .take(usize::from(panes[1].height))
            .map(|&i| self.project(i))
            .collect::<Vec<_>>()
            .join("\n");
        frame.render_widget(Paragraph::new(rows).wrap(Wrap { trim: false }), panes[1]);
        let hint = if self.editing.is_some() {
            "Type to filter · Ctrl+U clear · Enter apply · Esc cancel"
        } else {
            "↑↓ column  Space select  / filter  ←→ rows  Home/End  c reset  Esc back"
        };
        frame.render_widget(
            Paragraph::new(hint).style(cyan).wrap(Wrap { trim: false }),
            areas[3],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(text: &str) -> Result<Preview, &'static str> {
        let mut b = CommandBlock::new("sample".into(), None, 0, 0, &[], None);
        b.stdout = text.into();
        Preview::new(&b, OutputStream::Both)
    }

    #[test]
    fn projection_and_filter_are_independent_and_reversible() {
        let mut v=preview(r#"[{"id":100,"tag":"first"},{"id":1234567890123456789012,"tag":"東京Web"},{"tag":null}]"#).unwrap();
        let send = |v: &mut Preview, code| v.key(KeyEvent::new(code, KeyModifiers::NONE));
        send(&mut v, KeyCode::Char(' '));
        send(&mut v, KeyCode::Down);
        for c in "/東京WEB".chars() {
            send(&mut v, KeyCode::Char(c));
        }
        assert_eq!(v.matches, [1]);
        assert_eq!(v.project(1), r#"#2  "id": 1234567890123456789012"#);
        send(&mut v, KeyCode::Enter);
        for c in "/other".chars() {
            send(&mut v, KeyCode::Char(c));
        }
        assert!(v.matches.is_empty());
        assert!(v.cancel_filter());
        assert_eq!(v.matches, [1]);
        send(&mut v, KeyCode::Char('c'));
        assert_eq!(v.matches, [0, 1, 2]);
        assert_eq!(v.project(2), r#"#3  "id": —   "tag": null"#);
    }

    #[test]
    fn filter_preserves_number_spelling_but_ignores_exponent_case() {
        let mut v = preview(r#"{"id":1E+3}"#).unwrap();
        for q in ["1E+3", "1e+3"] {
            v.editing = Some(q.into());
            v.refresh();
            assert_eq!(v.matches, [0]);
            assert_eq!(v.project(0), r#"#1  "id": 1E+3"#);
        }
    }

    #[test]
    fn malformed_or_ambiguous_rows_do_not_leak_partial_results() {
        for raw in [
            "[]",
            "{}",
            "[1]",
            r#"{"a":1,"\u0061":2}"#,
            "{\"a\":1}\n{\"b\":",
            "{\"a\":1}\n... (truncated)",
            r#"{"a":1} trailing"#,
        ] {
            assert!(preview(raw).is_err(), "{raw}");
        }
        assert!(preview(&"{\"a\":1}\n".repeat(4097)).is_err());
        let v = preview(r#"{"a":"\u001b]52;stuff","b":{"secret":1}}"#).unwrap();
        assert!(!v.project(0).contains(['\u{1b}', '\n']));
        assert!(!v.project(0).contains("secret"));
    }
}
