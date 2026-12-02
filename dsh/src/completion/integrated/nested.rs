//! Static completion inside a command substitution. The body is parsed as
//! shell source, but its future cwd and runtime state are unknown.
use super::*;
use std::ops::Range;

impl IntegratedCompletionEngine {
    pub(super) fn complete_substitution(
        &self,
        input: &str,
        cursor_byte: usize,
        body: Range<usize>,
        max_results: usize,
    ) -> CompletionResult {
        let cursor = input[body.start..cursor_byte].chars().count();
        let offset = input[..body.start].chars().count();
        let input = &input[body];
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        let target = self.dynamic_provider_target(&parsed);
        let mut result = CompletionResult::suppressed();
        if target
            .source
            .as_ref()
            .is_none_or(|source| source.suppressed)
            || crate::parser::check::after_leading_continuations(input)
                .trim_start_matches(crate::parser::check::SHELL_WHITESPACE)
                .starts_with('|')
        {
            return result;
        }
        let Some(range) = completion_replacement_range(input, cursor, &target) else {
            return result;
        };
        let candidates = match target.completion_context {
            parser::CompletionContext::ShortOption
            | parser::CompletionContext::LongOption
            | parser::CompletionContext::SubCommand => self.collect_static_name_candidates(&target),
            _ => {
                let database = self.command_completion.lock();
                if let Some(arg_type @ ArgumentType::Choice(_)) =
                    argument_type_for_completion_context(&database, &target)
                {
                    ArgumentGenerator::new(&database)
                        .generate_candidates_for_type(&arg_type, &target)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|candidate| self.convert_to_enhanced_candidate(candidate))
                        .collect()
                } else {
                    Vec::new()
                }
            }
        };
        result.candidates = self.deduplicate_and_sort(candidates, max_results, None, None);
        if !result.candidates.is_empty() {
            result.disposition = CompletionDisposition::Allowed;
            result.replacement_range = Some(CompletionReplacementRange {
                start: offset + range.start,
                end: offset + range.end,
            });
        }
        result
    }
}
