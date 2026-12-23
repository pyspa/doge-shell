//! Static and local filesystem completion in the innermost command
//! substitution. The body is inspected without running its commands.
use super::*;
use std::ops::Range;

impl IntegratedCompletionEngine {
    pub(super) async fn complete_substitution(
        &self,
        input: &str,
        cursor_byte: usize,
        body: Range<usize>,
        current_dir: &Path,
        max_results: usize,
    ) -> CompletionResult {
        use parser::CompletionContext;
        let cursor = input[body.start..cursor_byte].chars().count();
        let offset = input[..body.start].chars().count();
        let input = &input[body];
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        let (target, prefixes) = self.provider_target_with_env(&parsed);
        if target
            .source
            .as_ref()
            .is_none_or(|source| source.suppressed)
            || crate::parser::check::after_leading_continuations(input)
                .trim_start_matches(crate::parser::check::SHELL_WHITESPACE)
                .starts_with('|')
        {
            return CompletionResult::suppressed();
        }
        if let Some(mut result) = self
            .attached_name(input, cursor, &target, max_results)
            .or_else(|| self.complete_abbr(input, cursor, &target, current_dir, max_results))
        {
            if let Some(range) = &mut result.replacement_range {
                range.start += offset;
                range.end += offset;
            }
            return result;
        }
        if !matches!(
            reference::Reference::at_cursor(&parsed, cursor),
            reference::ReferenceSite::Ordinary,
        ) {
            return CompletionResult::suppressed();
        }
        let Some(range) = completion_replacement_range(input, cursor, &target) else {
            return CompletionResult::suppressed();
        };
        let request = CompletionRequest::new(input, current_dir, max_results, cursor);
        let argument = self.argument_type_for_completion_context(&target);
        let mut path_component = None;
        let candidates = if matches!(
            target.completion_context,
            CompletionContext::ShortOption
                | CompletionContext::LongOption
                | CompletionContext::SubCommand
        ) {
            self.collect_static_name_candidates(&target)
        } else if let Some(arg_type @ ArgumentType::Choice(_)) = &argument {
            let database = self.command_completion.lock();
            ArgumentGenerator::new(&database)
                .generate_candidates_for_type(arg_type, &target)
                .unwrap_or_default()
                .into_iter()
                .map(|candidate| self.convert_to_enhanced_candidate(candidate))
                .collect()
        } else if matches!(
            (&target.completion_context, &argument),
            (
                CompletionContext::Argument { .. },
                None | Some(ArgumentType::File { .. } | ArgumentType::Directory)
            ) | (
                CompletionContext::OptionValue { .. },
                Some(ArgumentType::File { .. } | ArgumentType::Directory)
            )
        ) {
            use crate::completion::shell_path::{
                inherited_completion_quote, is_literal_path_word, quote_at_end,
            };
            let start = range.start.min(cursor);
            let mut raw = slice_chars(input, start, cursor.min(range.end));
            let inherited = inherited_completion_quote(input, start);
            if let Some(quote) = inherited {
                raw.insert(0, quote);
            }
            // An apparent closing delimiter inside an unfinished quote can
            // belong to the command being edited.
            let tail = slice_chars(input, cursor.min(range.end), range.end);
            if !is_literal_path_word(&slice_chars(input, range.start, range.end), inherited)
                || (tail.contains(')') && quote_at_end(&format!("{raw}{tail}")).is_some())
            {
                return CompletionResult::suppressed();
            }
            path_component =
                match self.path_component_at(&request, &target, Some(range), argument.as_ref()) {
                    Some(None) => return CompletionResult::suppressed(),
                    component => component.flatten(),
                };
            let component_query = path_component
                .as_ref()
                .map(|component| (component.raw_query().to_owned(), component.query()));
            let mut filesystem = self.filesystem_context(current_dir);
            let Some(steps) = self.git_directory_steps(&target, &parsed, &prefixes) else {
                return CompletionResult::suppressed();
            };
            let target = target.into_owned();
            let paths = tokio::task::spawn_blocking(move || {
                if steps.apply(&mut filesystem).is_none() {
                    return Vec::new();
                }
                let filesystem = filesystem.for_cursor(&target);
                if let Some((raw, query)) = component_query {
                    return path_component::directory_matches(&raw, &query, &filesystem);
                }
                local_paths(&raw, argument.as_ref(), &filesystem)
            })
            .await
            .unwrap_or_default();
            paths
                .into_iter()
                .map(|candidate| self.convert_to_enhanced_candidate(candidate))
                .collect()
        } else {
            Vec::new()
        };
        if candidates.is_empty() {
            return CompletionResult::suppressed();
        }
        CompletionResult {
            disposition: CompletionDisposition::Allowed,
            candidates: self.deduplicate_and_sort(candidates, max_results, None, None),
            framework: crate::completion::default_completion_framework(),
            replacement_range: Some(CompletionReplacementRange {
                start: offset + range.start,
                end: offset + range.end,
            }),
            path_component,
        }
    }
}

fn local_paths(
    raw: &str,
    argument: Option<&ArgumentType>,
    filesystem: &FileSystemContext,
) -> Vec<CompletionCandidate> {
    let mut candidates = match argument {
        Some(ArgumentType::Directory) => {
            FileSystemGenerator::directory_candidates(raw, Some(filesystem))
        }
        Some(ArgumentType::File { extensions }) => {
            FileSystemGenerator::file_candidates(raw, extensions.as_ref(), Some(filesystem))
        }
        _ => FileSystemGenerator::file_candidates(raw, None, Some(filesystem)),
    }
    .unwrap_or_default();
    if crate::completion::shell_path::decode_literal_word(raw).starts_with("./") {
        for candidate in &mut candidates {
            if !candidate.text.starts_with("./") {
                candidate.text.insert_str(0, "./");
            }
        }
    }
    candidates
}
