//! Completion's tolerant source view. Execution syntax is never evaluated here:
//! lexical words keep nested syntax opaque and only outer control operators
//! split invocations. Coordinates are bytes until the editor replacement edge.
use super::shell_token::ShellTokenSpan;
use crate::parser::{Rule, ShellParser};
use pest::{Parser, iterators::Pair};
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub struct CommandSource {
    pub(crate) input: String,
    pub(crate) cursor: usize,
    pub(crate) words: Vec<ShellTokenSpan>,
    pub(crate) cursor_word: usize,
    /// Index of argv0 (or the empty command gap), distinct from prefix words.
    pub(crate) command_word: usize,
    pub(crate) argument_start: usize,
    pub(crate) multiple: bool,
    pub(crate) suppressed: bool,
}

impl CommandSource {
    /// Arguments of this invocation with their source indexes, excluding shell redirections.
    pub(crate) fn argv(&self) -> impl Iterator<Item = (usize, &str)> {
        let mut redirect_target = false;
        self.words
            .iter()
            .enumerate()
            .skip(self.command_word + 1)
            .map(|(index, word)| (index, word.raw.as_str()))
            .filter(move |(_, word)| {
                if redirect_target {
                    redirect_target = false;
                    return false;
                }
                redirect_target = super::parser::CommandLineParser::is_redirect_operator(word);
                !redirect_target
            })
    }

    pub(crate) fn cursor_follows_redirect(&self) -> bool {
        self.cursor_word
            .checked_sub(1)
            .and_then(|index| self.words.get(index))
            .is_some_and(|word| super::parser::CommandLineParser::is_redirect_operator(&word.raw))
    }

    pub(crate) fn raw_index(&self, raw_len: usize) -> Option<usize> {
        self.cursor_word
            .checked_sub(self.words.len().saturating_sub(raw_len))
    }
}

pub(crate) struct CommandSegment {
    pub(crate) range: Range<usize>,
    pub(crate) multiple: bool,
    pub(crate) suppressed: bool,
}

pub(crate) fn char_to_byte(input: &str, cursor: usize) -> usize {
    input
        .char_indices()
        .nth(cursor)
        .map_or(input.len(), |(i, _)| i)
}

pub(crate) fn floor_byte(input: &str, cursor: usize) -> usize {
    let mut cursor = cursor.min(input.len());
    while !input.is_char_boundary(cursor) {
        cursor -= 1;
    }
    cursor
}

pub(crate) fn word_span(raw: &str, byte_start: usize, char_start: usize) -> ShellTokenSpan {
    ShellTokenSpan {
        raw: raw.to_string(),
        byte_start,
        byte_end: byte_start + raw.len(),
        char_start,
        char_end: char_start + raw.chars().count(),
    }
}

pub(crate) fn words(input: &str) -> Vec<ShellTokenSpan> {
    let Ok(mut pairs) = ShellParser::parse(Rule::completion_scan, input) else {
        return Vec::new();
    };
    scanned_words(input, pairs.next().unwrap())
}

fn scanned_words(input: &str, scan: Pair<'_, Rule>) -> Vec<ShellTokenSpan> {
    let (mut byte_end, mut char_end) = (0, 0);
    scan.into_inner()
        .filter(|p| {
            matches!(
                p.as_rule(),
                Rule::completion_word | Rule::completion_redirect
            )
        })
        .map(|p| {
            let start = p.as_span().start();
            let span = word_span(
                p.as_str(),
                start,
                char_end + input[byte_end..start].chars().count(),
            );
            (byte_end, char_end) = (span.byte_end, span.char_end);
            span
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CompletionScope {
    Outer,
    Substitution(Range<usize>),
    Opaque,
}

/// Find the innermost editable command body without making nested operators
/// visible to the outer invocation or the REPL's AI marker recognition.
pub(crate) fn completion_scope(input: &str, cursor: usize) -> CompletionScope {
    if !input.contains('(') {
        return CompletionScope::Outer;
    }
    let Ok(mut pairs) = ShellParser::parse(Rule::completion_scan, input) else {
        return CompletionScope::Opaque;
    };
    let includes_cursor = |pair: &pest::iterators::Pair<'_, Rule>| {
        let span = pair.as_span();
        (span.start()..=span.end()).contains(&cursor)
    };
    pairs
        .next()
        .unwrap()
        .into_inner()
        .filter(|pair| pair.as_rule() == Rule::completion_word && includes_cursor(pair))
        .map(|word| scope_in_parts(word, cursor))
        .find(|scope| *scope != CompletionScope::Outer)
        .unwrap_or(CompletionScope::Outer)
}

fn scope_in_parts(pair: pest::iterators::Pair<'_, Rule>, cursor: usize) -> CompletionScope {
    let mut opaque = false;
    for part in pair.into_inner() {
        match part.as_rule() {
            Rule::scan_word => {
                let span = part.as_span();
                if (span.start()..=span.end()).contains(&cursor) {
                    return scope_in_parts(part, cursor);
                }
            }
            // Quoting keeps the word together, but an embedded $(...) still
            // has its own completion scope, even next to other word parts.
            Rule::scan_double => match scope_in_parts(part, cursor) {
                CompletionScope::Outer => {}
                CompletionScope::Opaque => opaque = true,
                body @ CompletionScope::Substitution(_) => return body,
            },
            Rule::scan_substitution => {
                let body = part
                    .into_inner()
                    .find(|child| child.as_rule() == Rule::scan_substitution_body)
                    .expect("a command substitution always has a body");
                let span = body.as_span();
                if (span.start()..=span.end()).contains(&cursor) {
                    return match scope_in_parts(body, cursor) {
                        CompletionScope::Outer => {
                            CompletionScope::Substitution(span.start()..span.end())
                        }
                        inner => inner,
                    };
                }
                // Even after the closing delimiter, replacing the containing
                // word as a literal path would erase the expansion.
                opaque = true;
            }
            Rule::scan_process | Rule::scan_arithmetic | Rule::scan_group => opaque = true,
            Rule::scan_parameter | Rule::scan_quoted_parameter => {
                let reference = if part.as_rule() == Rule::scan_quoted_parameter {
                    Rule::completion_ref_quoted_parameter
                } else {
                    Rule::completion_ref_parameter
                };
                let span = part.as_span();
                if part.into_inner().flatten().any(|child| {
                    matches!(
                        child.as_rule(),
                        Rule::scan_substitution | Rule::scan_process
                    )
                }) && !cursor.checked_sub(span.start()).is_some_and(|offset| {
                    parameter_allows_outer_scope(reference, span.as_str(), offset)
                }) {
                    opaque = true;
                }
            }
            _ => {}
        }
    }
    if opaque {
        CompletionScope::Opaque
    } else {
        CompletionScope::Outer
    }
}

fn parameter_allows_outer_scope(reference: Rule, input: &str, offset: usize) -> bool {
    ShellParser::parse(reference, input)
        .ok()
        .and_then(|mut pairs| pairs.next())
        .is_some_and(|pair| {
            pair.into_inner().any(|part| {
                let span = part.as_span();
                match part.as_rule() {
                    Rule::completion_ref_name => (span.start()..=span.end()).contains(&offset),
                    Rule::completion_parameter_close => offset >= span.end(),
                    _ => false,
                }
            })
        })
}

pub(crate) fn command_segment_at_cursor(input: &str, cursor: usize) -> CommandSegment {
    segment_scan(input, cursor).0
}

/// A conservative subset where both `completion_scan` and `commands`
/// consist solely of literal words. Byte and character offsets coincide.
/// Any possible shell syntax, including assignments, takes the grammar path.
pub(crate) fn plain_word_ranges(input: &str) -> Option<impl Iterator<Item = Range<usize>> + '_> {
    if !input
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'\t' | b'-' | b'_' | b'.' | b'/'))
    {
        return None;
    }
    let mut offset = 0;
    Some(input.split([' ', '\t']).filter_map(move |word| {
        let start = offset;
        let end = start + word.len();
        offset = end + 1;
        (start != end).then_some(start..end)
    }))
}

pub(super) fn segment_with_words(
    input: &str,
    cursor: usize,
) -> (CommandSegment, Vec<ShellTokenSpan>) {
    if let Some(words) = plain_word_ranges(input) {
        let spans = words
            .map(|r| word_span(&input[r.clone()], r.start, r.start))
            .collect();
        return (
            CommandSegment {
                range: 0..input.len(),
                multiple: false,
                suppressed: false,
            },
            spans,
        );
    }
    let (segment, scan) = segment_scan(input, cursor);
    // Only a scan of exactly the active segment has the right lexical context
    // and coordinates. Re-tokenize isolated pipeline stages as before.
    let spans = match scan {
        Some(pair) if segment.range == (0..input.len()) => scanned_words(input, pair),
        _ => words(&input[segment.range.clone()]),
    };
    (segment, spans)
}

fn segment_scan(input: &str, cursor: usize) -> (CommandSegment, Option<Pair<'_, Rule>>) {
    use crate::parser::check::{SHELL_WHITESPACE, after_leading_continuations};

    let cursor = floor_byte(input, cursor);
    // A line-head pipe reads the previous output. Scan its downstream command
    // in its own coordinates, then map the active segment back to the editor.
    let head = after_leading_continuations(input).trim_start_matches(SHELL_WHITESPACE);
    let Some(tail) = head.strip_prefix('|') else {
        return scan_segment(input, cursor);
    };
    let pipe = input.len() - head.len();
    let start = if tail
        .trim_start_matches("\\\n")
        .starts_with(['|', '>', ':', '&'])
    {
        pipe
    } else {
        input.len() - after_leading_continuations(tail).len()
    };
    if cursor < start {
        // The only completable sites in the skipped prefix are gaps after
        // the pipe. Inserting between a backslash and LF breaks the splice.
        let inside_splice = input[..cursor].ends_with('\\') && input[cursor..].starts_with('\n');
        return (
            CommandSegment {
                range: cursor..cursor,
                multiple: true,
                suppressed: cursor <= pipe || inside_splice,
            },
            None,
        );
    }
    let (mut segment, _) = scan_segment(&input[start..], cursor - start);
    segment.range = start + segment.range.start..start + segment.range.end;
    segment.multiple = true;
    (segment, None)
}

fn scan_segment(input: &str, cursor: usize) -> (CommandSegment, Option<Pair<'_, Rule>>) {
    let mut result = CommandSegment {
        range: 0..input.len(),
        multiple: false,
        suppressed: false,
    };
    let Ok(mut pairs) = ShellParser::parse(Rule::completion_scan, input) else {
        result.suppressed = true;
        return (result, None);
    };
    let scan = pairs.next().unwrap();
    let mut has_word = false;
    let mut special_start = None;
    for pair in scan.clone().into_inner() {
        let span = pair.as_span();
        match pair.as_rule() {
            Rule::line_continuation => {
                // Inserting between the backslash and LF would break the splice.
                if span.start() < cursor && cursor < span.end() {
                    result.suppressed = true;
                }
            }
            Rule::completion_word => {
                // A capture suffix has no following command without a separator.
                if special_start.is_some() {
                    result.suppressed = true;
                }
                has_word = true;
            }
            Rule::completion_redirect => {}
            Rule::completion_unsupported => result.suppressed = true,
            Rule::comment => {
                if cursor >= span.start() && cursor <= span.end() {
                    result.suppressed = true;
                }
            }
            Rule::completion_struct | Rule::completion_capture => {
                if cursor >= span.start() && cursor <= span.end() {
                    result.suppressed = true;
                }
                special_start = Some(span.start());
            }
            Rule::completion_control | Rule::completion_newline => {
                let newline = pair.as_rule() == Rule::completion_newline;
                // A newline after &&/||/| continues the pending RHS. Blank lines
                // are legal; consecutive control operators are not.
                if !has_word && !newline {
                    result.suppressed = true;
                }
                if special_start.is_some_and(|start| start <= cursor && cursor <= span.start()) {
                    result.suppressed = true;
                }
                result.multiple = true;
                if span.start() < cursor && cursor < span.end() {
                    result.suppressed = true;
                }
                if span.end() <= cursor {
                    result.range.start = span.end();
                } else if span.start() >= cursor {
                    result.range.end = span.start();
                    // Commands beyond this boundary cannot change the cursor's context.
                    break;
                }
                has_word = false;
                special_start = None;
            }
            _ => {}
        }
    }
    if special_start.is_some_and(|start| cursor >= start) {
        result.suppressed = true;
    }
    (result, Some(scan))
}

/// Tab and Enter recognize different input shortcuts.
pub(crate) enum PipeTrigger {
    Tab,
    Enter,
}

/// Tab considers both markers because the first prompt owns its remaining
/// text. Enter independently looks for its output-analysis marker.
pub(crate) fn top_level_pipe_marker(input: &str, trigger: PipeTrigger) -> Option<usize> {
    let markers: &[&str] = match trigger {
        PipeTrigger::Tab => &["|?", "|!"],
        PipeTrigger::Enter => &["|!"],
    };
    if !markers.iter().any(|marker| input.contains(marker)) {
        return None;
    }
    let pairs = ShellParser::parse(Rule::completion_scan, input)
        .ok()?
        .next()?;
    for pair in pairs.into_inner() {
        let start = pair.as_span().start();
        if pair.as_rule() == Rule::completion_control
            && pair.as_str() == "|"
            && markers
                .iter()
                .any(|marker| input[start..].starts_with(marker))
        {
            let prefix = &input[..start];
            let segment = match trigger {
                PipeTrigger::Tab => {
                    let segment = command_segment_at_cursor(prefix, start);
                    if segment.multiple
                        && prefix[segment.range.clone()]
                            .trim_matches(crate::parser::check::SHELL_WHITESPACE)
                            .is_empty()
                    {
                        continue;
                    }
                    segment
                }
                // Output analysis runs the left side in an isolated shell.
                // Only interactive completion can use the previous output.
                PipeTrigger::Enter => scan_segment(prefix, start).0,
            };
            if !segment.suppressed {
                return Some(start);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
