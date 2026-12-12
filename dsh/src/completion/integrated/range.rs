//! Character-range math for completion replacement: which slice of the input
//! a chosen candidate replaces, including the special case of an
//! `--opt=value`/`-ovalue` option value embedded in the same token.
use super::*;
use crate::completion::command_segment::{CompletionScope, completion_scope};
use crate::completion::parser;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionReplacementRange {
    pub start: usize,
    pub end: usize,
}

/// One immutable input/cursor pair for a suggestion pass. Only the raw
/// range is shared: alias and option corrections belong to the target.
pub(crate) struct CompletionInput<'a> {
    input: &'a str,
    cursor: usize,
    range: std::cell::OnceCell<Option<CompletionReplacementRange>>,
}

impl<'a> CompletionInput<'a> {
    pub(super) fn new(input: &'a str, cursor: usize) -> Self {
        Self {
            input,
            cursor,
            range: std::cell::OnceCell::new(),
        }
    }

    pub(crate) fn at_end(input: &'a str) -> Self {
        Self::new(input, input.chars().count())
    }

    pub(crate) fn text(&self) -> &'a str {
        self.input
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) fn token_range(&self) -> Option<CompletionReplacementRange> {
        *self
            .range
            .get_or_init(|| token_range_at_cursor(self.input, self.cursor))
    }

    pub(super) fn replacement_range(
        &self,
        target: &ParsedCommandLine,
    ) -> Option<CompletionReplacementRange> {
        Some(adjusted_range(
            self.input,
            self.cursor,
            self.token_range()?,
            target,
        ))
    }
}

pub(super) fn completion_replacement_range(
    input: &str,
    cursor_pos: usize,
    parsed_command_line: &ParsedCommandLine,
) -> Option<CompletionReplacementRange> {
    CompletionInput::new(input, cursor_pos).replacement_range(parsed_command_line)
}

fn adjusted_range(
    input: &str,
    cursor_pos: usize,
    mut token_range: CompletionReplacementRange,
    parsed_command_line: &ParsedCommandLine,
) -> CompletionReplacementRange {
    if parsed_command_line.command == "pacman"
        && matches!(&parsed_command_line.completion_context,
            parser::CompletionContext::OptionValue { option_name, .. }
            if matches!(option_name.as_str(), "--ignore" | "--ignoregroup"))
        && let Some(next_comma) = input
            .chars()
            .skip(cursor_pos)
            .take(token_range.end.saturating_sub(cursor_pos))
            .position(|c| c == ',')
    {
        token_range.end = cursor_pos + next_comma;
    }
    if matches!(
        parsed_command_line.completion_context,
        parser::CompletionContext::OptionValue { .. }
    ) {
        // The corrector already identified the raw value before the cursor.
        // Map its length back to the public input, including inside wrappers.
        let cursor = cursor_pos.min(token_range.end);
        let prefix = slice_chars(input, token_range.start, cursor);
        if prefix.ends_with(&parsed_command_line.current_token) {
            token_range.start = cursor - parsed_command_line.current_token.chars().count();
        }
    }
    token_range
}

pub(crate) fn token_range_at_cursor(
    input: &str,
    cursor_pos: usize,
) -> Option<CompletionReplacementRange> {
    editable_token_range_at_cursor(input, cursor_pos, 0)
}

/// Only edit the current prompt. A quoted word can start on a previous
/// prompt while the reference under the cursor is entirely on this one.
pub(crate) fn editable_token_range_at_cursor(
    input: &str,
    cursor_pos: usize,
    editable_start: usize,
) -> Option<CompletionReplacementRange> {
    let cursor_pos = cursor_pos.min(input.chars().count());
    let cursor_byte = crate::completion::command_segment::char_to_byte(input, cursor_pos);
    match completion_scope(input, cursor_byte) {
        CompletionScope::Outer => outer_editable_range(input, cursor_byte, editable_start),
        CompletionScope::Opaque => None,
        CompletionScope::Substitution(body) => {
            let offset = input[..body.start].chars().count();
            let range = outer_editable_range(
                &input[body.clone()],
                cursor_byte - body.start,
                editable_start.saturating_sub(offset),
            )?;
            Some(CompletionReplacementRange {
                start: offset + range.start,
                end: offset + range.end,
            })
        }
    }
}

fn outer_editable_range(
    input: &str,
    cursor_byte: usize,
    editable_start: usize,
) -> Option<CompletionReplacementRange> {
    let parsed = parser::CommandLineParser::new().parse(input, cursor_byte);
    let source = parsed.source.as_ref()?;
    if source.suppressed {
        return None;
    }
    // Share cursor ownership with provider dispatch, including adjacent redirect
    // operators/targets and zero-width gaps. Never rediscover words by value.
    let word = source.words.get(source.cursor_word)?;
    let offset = input[..cursor_byte.saturating_sub(source.cursor)]
        .chars()
        .count();
    let token_range = CompletionReplacementRange {
        start: offset + word.char_start,
        end: offset + word.char_end,
    };
    let reference_site =
        reference::Reference::at_cursor(&parsed, input[..cursor_byte].chars().count());
    if matches!(reference_site, reference::ReferenceSite::Protected { .. }) {
        return None;
    }
    if token_range.start >= editable_start {
        return Some(token_range);
    }
    let reference::ReferenceSite::Name(_, reference_range) = reference_site else {
        return None;
    };
    (reference_range.start >= editable_start).then_some(reference_range)
}

pub(super) fn slice_chars(input: &str, start: usize, end: usize) -> String {
    input
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

pub(super) fn replace_char_range(
    input: &str,
    start: usize,
    end: usize,
    replacement: &str,
) -> String {
    let mut result = String::with_capacity(input.len() + replacement.len());
    for (index, ch) in input.chars().enumerate() {
        if index == start {
            result.push_str(replacement);
        }
        if index < start || index >= end {
            result.push(ch);
        }
    }
    if start >= input.chars().count() {
        result.push_str(replacement);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggestion_pass_reuses_only_the_original_source_range() {
        let raw = CompletionInput::at_end("echo あ | git --file=名");
        assert!(raw.range.get().is_none());
        let expected = raw.token_range().unwrap();
        assert_eq!(
            slice_chars(raw.text(), expected.start, expected.end),
            "--file=名"
        );
        assert_eq!(raw.range.get(), Some(&Some(expected)));
        let parsed = CommandLineParser::new().parse(raw.text(), raw.text().len());
        assert!(matches!(
            parsed.completion_context,
            parser::CompletionContext::OptionValue { .. }
        ));
        let adjusted = raw.replacement_range(&parsed).unwrap();
        assert_eq!(slice_chars(raw.text(), adjusted.start, adjusted.end), "名");
        assert_eq!(raw.token_range(), Some(expected));
        let other = CompletionInput::new(raw.text(), 6);
        assert_ne!(other.token_range(), Some(expected));
    }
}
