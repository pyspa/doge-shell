//! Modal views over the browser's immutable session snapshot.
use super::model::{BrowserAction, BrowserOutcome};
use super::values::{Draft, Item};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use dsh_builtin::block_diff::{Pair, browser_report};
use dsh_types::text::quote_shell_word;
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    style::{Color, Style},
    text::Line,
    widgets::{List, ListState, Paragraph, Wrap},
};

pub(super) enum Inspect {
    Json(Box<super::json_preview::Preview>),
    Failures(super::failures::Failures),
    Compare {
        handoff: Option<Box<super::handoff::Handoff>>,
        pair: Box<Pair>,
        tail: bool,
        report: String,
        scroll: u16,
    },
    Pick {
        items: Vec<Item>,
        matches: Vec<usize>,
        query: String,
        selected: usize,
        confirm: bool,
    },
}

pub(super) fn wrapped_lines(text: &str, width: u16) -> Vec<Line<'_>> {
    use unicode_width::UnicodeWidthChar;
    let mut result = Vec::new();
    for line in text.lines() {
        let (mut start, mut used) = (0, 0);
        for (i, c) in line.char_indices() {
            let w = c.width().unwrap_or(0);
            if used > 0 && used + w > usize::from(width) {
                result.push(Line::from(&line[start..i]));
                start = i;
                used = 0;
            }
            used += w;
        }
        result.push(Line::from(&line[start..]));
    }
    result
}

impl Inspect {
    pub fn compare(pair: Pair) -> Self {
        let report = browser_report(&pair, false);
        Self::Compare {
            handoff: None,
            pair: Box::new(pair),
            report,
            tail: false,
            scroll: 0,
        }
    }

    pub fn pick(items: Vec<Item>) -> Self {
        Self::Pick {
            matches: (0..items.len()).collect(),
            items,
            query: String::new(),
            selected: 0,
            confirm: false,
        }
    }

    pub fn back(&mut self) -> bool {
        if let Self::Json(view) = self {
            return view.cancel_filter();
        }
        if let Self::Compare { handoff, .. } = self
            && let Some(report) = handoff
        {
            if !report.back() {
                *handoff = None;
            }
            return true;
        }
        false
    }

    pub fn key(&mut self, key: KeyEvent) -> BrowserAction {
        use KeyCode::*;
        match self {
            Self::Json(view) => return view.key(key),
            Self::Failures(view) => return view.key(key.code),
            Self::Compare {
                handoff: Some(draft),
                ..
            } => return draft.key(key),
            Self::Compare {
                handoff,
                pair,
                tail,
                report,
                scroll,
            } => match key.code {
                Char('h') if pair[1].1.exit_code != 0 => {
                    *handoff = Some(Box::new(super::handoff::Handoff::new(pair, *tail)));
                }
                Char('t') => {
                    *tail = !*tail;
                    *report = browser_report(pair, *tail);
                    *scroll = 0;
                }
                Up | Char('k') => *scroll = scroll.saturating_sub(1),
                Down | Char('j') => *scroll = scroll.saturating_add(1),
                PageUp => *scroll = scroll.saturating_sub(10),
                PageDown => *scroll = scroll.saturating_add(10),
                Home => *scroll = 0,
                End => *scroll = u16::MAX,
                _ => return BrowserAction::Noop,
            },
            Self::Pick {
                items,
                matches,
                query,
                selected,
                confirm,
            } => {
                if *confirm {
                    *confirm = false;
                    if key.code != Char('y') {
                        return BrowserAction::Redraw;
                    }
                } else {
                    match key.code {
                        Enter => {
                            if matches
                                .get(*selected)
                                .is_some_and(|i| items[*i].value.starts_with('-'))
                            {
                                *confirm = true;
                                return BrowserAction::Redraw;
                            }
                        }
                        Up | Down | PageUp | PageDown | Home | End => {
                            let last = matches.len().saturating_sub(1);
                            *selected = match key.code {
                                Up => selected.saturating_sub(1),
                                Down => (*selected + 1).min(last),
                                PageUp => selected.saturating_sub(10),
                                PageDown => (*selected + 10).min(last),
                                Home => 0,
                                _ => last,
                            };
                            return BrowserAction::Redraw;
                        }
                        _ => {
                            match key.code {
                                Backspace => {
                                    query.pop();
                                }
                                Char(c)
                                    if !key
                                        .modifiers
                                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                                        && !c.is_control()
                                        && query.len() < 128 =>
                                {
                                    query.push(c)
                                }
                                _ => return BrowserAction::Noop,
                            }
                            *selected = 0;
                            let needle = query.to_lowercase();
                            *matches = items
                                .iter()
                                .enumerate()
                                .filter(|(_, item)| {
                                    item.label.to_lowercase().contains(&needle)
                                        || item.value.to_lowercase().contains(&needle)
                                })
                                .map(|(i, _)| i)
                                .collect();
                            return BrowserAction::Redraw;
                        }
                    }
                }
                if let Some(i) = matches.get(*selected) {
                    return BrowserAction::Finish(BrowserOutcome::InsertArgument(
                        quote_shell_word(&items[*i].value),
                    ));
                }
            }
        }
        BrowserAction::Redraw
    }

    pub fn draw(&mut self, frame: &mut Frame, draft: Option<&Draft>, status: Option<&str>) {
        let highlight = Style::default().fg(Color::Cyan);
        let area = frame.area();
        match self {
            Self::Json(view) => view.draw(frame),
            Self::Failures(view) => view.draw(frame),
            Self::Compare {
                handoff: Some(draft),
                ..
            } => draft.draw(frame, status),
            Self::Compare {
                pair,
                tail,
                report,
                scroll,
                ..
            } => {
                let rows = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([Constraint::Length(1), Constraint::Min(1)])
                    .split(area);
                let handoff = if pair[1].1.exit_code != 0 {
                    "h report  "
                } else {
                    ""
                };
                let label = if *tail { "tail" } else { "head" };
                frame.render_widget(
                    Paragraph::new(format!(
                        "Last success ({label})  {handoff}t toggle  ↑↓ scroll  Esc back"
                    ))
                    .style(highlight),
                    rows[0],
                );
                let lines = wrapped_lines(report, rows[1].width);
                let max = lines.len().saturating_sub(rows[1].height as usize);
                let p = Paragraph::new(lines);
                *scroll = (*scroll).min(max.min(u16::MAX as usize) as u16);
                frame.render_widget(p.scroll((*scroll, 0)), rows[1]);
            }
            Self::Pick {
                items,
                matches,
                query,
                selected,
                confirm,
            } => {
                let rows = Layout::default()
                    .direction(Direction::Vertical)
                    .constraints([
                        Constraint::Length(1),
                        Constraint::Min(1),
                        Constraint::Length(1),
                        Constraint::Length(3),
                        Constraint::Length(1),
                    ])
                    .split(area);
                frame.render_widget(
                    Paragraph::new(format!(
                        "Insert value ({}/{})  Filter: {query}",
                        matches.len(),
                        items.len()
                    ))
                    .style(highlight),
                    rows[0],
                );
                let list = List::new(matches.iter().map(|i| {
                    let item = &items[*i];
                    format!("{}  {}", item.label, quote_shell_word(&item.value))
                }))
                .highlight_symbol("› ")
                .highlight_style(Style::default().bg(Color::DarkGray));
                let mut state = ListState::default();
                state.select((!matches.is_empty()).then_some(*selected));
                frame.render_stateful_widget(list, rows[1], &mut state);
                if let (Some(draft), Some(i)) = (draft, matches.get(*selected)) {
                    let (before, after) =
                        draft.preview(&quote_shell_word(&items[*i].value), area.width);
                    frame.render_widget(Paragraph::new(before), rows[2]);
                    frame.render_widget(
                        Paragraph::new(after)
                            .wrap(Wrap { trim: false })
                            .style(highlight),
                        rows[3],
                    );
                }
                let hint = if *confirm {
                    "May be an option! y insert / Esc cancel"
                } else {
                    "↑↓ select  Enter insert  Esc back"
                };
                frame.render_widget(
                    Paragraph::new(hint).style(Style::default().fg(Color::Yellow)),
                    rows[4],
                );
            }
        }
    }
}
