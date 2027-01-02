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

/// One immutable input/cursor pair for a suggestion pass. The range stays
/// in raw coordinates even after handing off the parse for normalization.
pub(crate) struct CompletionInput<'a> {
    input: &'a str,
    cursor: usize,
    range: std::cell::OnceCell<Option<CompletionReplacementRange>>,
    pending: std::cell::Cell<Option<Box<ParsedCommandLine>>>,
}

impl<'a> CompletionInput<'a> {
    pub(crate) fn new(input: &'a str, cursor: usize) -> Self {
        Self {
            input,
            cursor,
            range: std::cell::OnceCell::new(),
            pending: std::cell::Cell::new(None),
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
        *self.range.get_or_init(|| {
            resolve_range(self.input, self.cursor, 0, |parsed| {
                self.pending.set(Some(Box::new(parsed)));
            })
        })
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

impl IntegratedCompletionEngine {
    /// Share the normalized parse across history, ghost and filesystem lookups.
    pub(super) fn parsed_for_source(&self, source: &CompletionInput<'_>) -> Arc<ParsedCommandLine> {
        let input = source.text();
        let cursor_pos = source.cursor();
        let alias_generation = self.environment.read().variable_state.alias.generation();
        if let Some(cached) = self.parsed_cache.read().as_ref()
            && cached.input == input
            && cached.cursor_pos == cursor_pos
            && cached.alias_generation == alias_generation
        {
            return cached.parsed.clone();
        }

        let mut parsed = match source.pending.take() {
            Some(raw) => *raw,
            None => self.parser.parse(
                input,
                crate::completion::command_segment::char_to_byte(input, cursor_pos),
            ),
        };
        self.normalize_parsed_command_line(&mut parsed);

        let parsed = Arc::new(parsed);
        *self.parsed_cache.write() = Some(ParsedCommandLineCache {
            input: input.to_string(),
            cursor_pos,
            alias_generation,
            parsed: parsed.clone(),
        });

        parsed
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
    resolve_range(input, cursor_pos, editable_start, drop)
}

fn resolve_range(
    input: &str,
    cursor_pos: usize,
    editable_start: usize,
    save_outer: impl FnOnce(ParsedCommandLine),
) -> Option<CompletionReplacementRange> {
    let cursor_pos = cursor_pos.min(input.chars().count());
    let cursor_byte = crate::completion::command_segment::char_to_byte(input, cursor_pos);
    match completion_scope(input, cursor_byte) {
        CompletionScope::Outer => {
            let parsed = parser::CommandLineParser::new().parse(input, cursor_byte);
            let range = outer_editable_range(input, cursor_byte, editable_start, &parsed);
            save_outer(parsed);
            range
        }
        CompletionScope::Opaque => None,
        CompletionScope::Substitution(body) => {
            let offset = input[..body.start].chars().count();
            // A nested parse belongs to a different coordinate system.
            let inner = &input[body.clone()];
            let parsed = parser::CommandLineParser::new().parse(inner, cursor_byte - body.start);
            let range = outer_editable_range(
                inner,
                cursor_byte - body.start,
                editable_start.saturating_sub(offset),
                &parsed,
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
    parsed: &ParsedCommandLine,
) -> Option<CompletionReplacementRange> {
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
        reference::Reference::at_cursor(parsed, input[..cursor_byte].chars().count());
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

    #[test]
    fn normalization_consumes_the_outer_parse_without_changing_the_raw_range() {
        let env = Environment::new_synthetic();
        let engine = IntegratedCompletionEngine::new(env.clone());
        let input = CompletionInput::at_end("a 名");
        let range = input.token_range().unwrap();
        assert_eq!(range, CompletionReplacementRange { start: 2, end: 3 });
        let pending = input.pending.take().unwrap();
        assert_eq!(pending.command, "a");
        input.pending.set(Some(pending));
        for command in ["git", "echo"] {
            env.write()
                .variable_state
                .alias
                .insert("a".into(), format!("{command} fixed"));
            let parsed = engine.parsed_for_source(&input);
            assert_eq!(parsed.command, command);
            assert!(input.pending.take().is_none());
            assert_eq!(input.token_range(), Some(range));
        }
    }

    #[test]
    fn a_substitution_range_never_supplies_an_outer_parse() {
        let input = CompletionInput::at_end("echo $(git sta");
        let range = input.token_range().unwrap();
        assert_eq!(slice_chars(input.text(), range.start, range.end), "sta");
        assert!(input.pending.take().is_none());
        let engine = IntegratedCompletionEngine::new(Environment::new_synthetic());
        assert_eq!(engine.parsed_for_source(&input).command, "echo");
    }
}
