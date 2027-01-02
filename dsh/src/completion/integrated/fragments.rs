//! Cursor-local edits that retain the rest of a shell word verbatim.
use super::*;
use crate::completion::{generators::option::OptionGenerator, shell_path};

impl IntegratedCompletionEngine {
    pub(super) fn attached_name(
        &self,
        input: &str,
        cursor: usize,
        target: &ParsedCommandLine,
        max_results: usize,
    ) -> Option<CompletionResult> {
        if target.completion_context != parser::CompletionContext::LongOption {
            return None;
        }
        let range = token_range_at_cursor(input, cursor)?;
        let word = slice_chars(input, range.start, range.end);
        // The parser requires a nonempty option name. During an edit the
        // name can temporarily be just "--", with the value still attached.
        let (name, _) = parser::split_inline_long_option(&word)
            .or_else(|| word.strip_prefix("--=").map(|value| ("--", value)))?;
        let end = range.start + name.chars().count();
        if cursor > end {
            return None;
        }
        self.ensure_command_completion_loaded(&target.command);
        let options = {
            let db = self.command_completion.lock();
            let command = db.get_command(&target.command)?;
            if !name.starts_with("--") || name.contains(['\'', '"', '\\']) {
                return Some(CompletionResult::suppressed());
            }
            OptionGenerator::attached_names(command, target)
        };
        let candidates = options
            .into_iter()
            .map(|c| self.convert_to_enhanced_candidate(c))
            .collect::<Vec<_>>();
        Some(CompletionResult::for_range(
            self.deduplicate_and_sort(candidates, max_results, None, None),
            CompletionReplacementRange {
                start: range.start,
                end,
            },
        ))
    }

    pub(crate) fn history_value_allowed(&self, input: &str, cursor: usize, suffix: &str) -> bool {
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        let target = self.dynamic_provider_target(&parsed);
        let Some(ArgumentType::Choice(values)) = self.argument_type_for_completion_context(&target)
        else {
            return true;
        };
        let full = format!("{input}{suffix}");
        let Some(range) = completion_replacement_range(&full, cursor, &target) else {
            return true;
        };
        let raw = slice_chars(&full, range.start, range.end);
        !shell_path::is_literal_path_word(
            &raw,
            shell_path::inherited_completion_quote(&full, range.start),
        ) || values.contains(&shell_path::query_for_range(&full, range.start, range.end))
    }
}

pub(super) fn prepare_features(
    input: &str,
    cursor: usize,
    target: &mut Cow<'_, ParsedCommandLine>,
    range: &mut Option<CompletionReplacementRange>,
) -> Option<()> {
    let parser::CompletionContext::OptionValue {
        value_type: Some(ArgumentType::Dynamic { provider, .. }),
        ..
    } = &target.completion_context
    else {
        return Some(());
    };
    if provider != "cargo.feature" {
        return Some(());
    }
    let value = (*range)?;
    let raw = slice_chars(input, value.start, value.end);
    let mut quote = shell_path::inherited_completion_quote(input, value.start);
    let mut chars = raw.chars().enumerate().peekable();
    let mut start = value.start;
    let mut end = value.end;
    while let Some((i, c)) = chars.next() {
        let pos = value.start + i;
        let mut next = pos + 1;
        match c {
            // Quotes can surround an element or a list. Do not split
            // concatenated shell fragments into independent feature names.
            '"' | '\'' if quote == Some(c) => {
                let separator = chars
                    .peek()
                    .is_some_and(|(_, ch)| *ch == ',' || ch.is_whitespace());
                // The cursor just outside a closing quote is not inside
                // either element. Never include the quote in a replacement.
                if next == cursor || (!separator && (pos < cursor || chars.peek().is_some())) {
                    return None;
                }
                quote = None;
                if pos < cursor {
                    // Skip complete quoted elements before the active one.
                    continue;
                }
            }
            '"' | '\'' if quote.is_none() => {
                if pos != start || pos >= cursor {
                    return None;
                }
                quote = Some(c);
            }
            '\\' if quote.is_none() && chars.next_if(|(_, c)| c.is_whitespace()).is_some() => {
                next += 1
            }
            ',' => {}
            c if c.is_whitespace() => {}
            c if c.is_alphanumeric() || "-_+./".contains(c) => continue,
            _ => return None,
        }
        if next <= cursor {
            start = next;
        } else if pos >= cursor {
            end = pos;
            break;
        } else {
            return None;
        }
    }
    target.to_mut().current_token = slice_chars(input, start, cursor);
    *range = Some(CompletionReplacementRange { start, end });
    Some(())
}

impl CompletionResult {
    pub(super) fn for_range(
        candidates: Vec<EnhancedCandidate>,
        range: CompletionReplacementRange,
    ) -> Self {
        Self {
            disposition: if candidates.is_empty() {
                CompletionDisposition::Suppressed
            } else {
                CompletionDisposition::Allowed
            },
            candidates,
            framework: CompletionFrameworkKind::Skim,
            replacement_range: Some(range),
            path_component: None,
        }
    }
}
