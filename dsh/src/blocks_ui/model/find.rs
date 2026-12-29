//! Literal search over displayed lines of the selected stream.
use super::{BlockBrowser, BrowserAction, ansi};
use regex::{Regex, RegexBuilder};

pub(super) fn pattern(query: &str) -> Option<Regex> {
    if query.is_empty() {
        return None;
    }
    RegexBuilder::new(&regex::escape(query))
        .case_insensitive(true)
        .build()
        .ok()
}

pub(super) fn matches_output(query: &Regex, raw: &str) -> bool {
    if raw
        .bytes()
        .any(|b| b.is_ascii_control() && !matches!(b, b'\n' | b'\t'))
    {
        ansi::display_lines(raw)
            .iter()
            .any(|line| query.is_match(line))
    } else {
        query.is_match(raw)
    }
}

impl BlockBrowser {
    pub(in crate::blocks_ui) fn pattern(&self) -> Option<&Regex> {
        self.pattern.as_ref()
    }

    pub(super) fn jump(&mut self, direction: std::cmp::Ordering) -> BrowserAction {
        use std::cmp::Ordering::*;
        let Some(query) = self.pattern.clone() else {
            self.set_status("Type / to filter, then Enter to find matching lines");
            return BrowserAction::Redraw;
        };
        let current = self.output_scroll;
        let hits: Vec<_> = self
            .all_lines()
            .iter()
            .enumerate()
            .filter_map(|(i, line)| query.is_match(line).then_some(i))
            .collect();
        let count = hits.len();
        if count == 0 {
            self.set_status("No matching lines in this stream");
            return BrowserAction::Redraw;
        }
        let pos = match direction {
            Equal => 0,
            Greater => hits.partition_point(|&i| i <= current) % count,
            Less => (hits.partition_point(|&i| i < current) + count - 1) % count,
        };
        let line = hits[pos];
        self.folded.remove(&self.filtered[self.selected]);
        self.output_scroll = line;
        self.set_status(format!(
            "Match {}/{} · line {}   n next  N previous",
            pos + 1,
            count,
            line + 1
        ));
        BrowserAction::Redraw
    }
}
