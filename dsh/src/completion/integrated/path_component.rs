//! Complete one literal directory component while leaving later components
//! and the surrounding shell spelling in the editor.
use super::*;
use crate::completion::command_segment::char_to_byte;
use crate::completion::shell_path;
use std::collections::HashMap;

#[derive(Debug)]
pub(crate) struct PathComponent {
    range: CompletionReplacementRange,
    raw_query: String,
    quote: Option<char>,
    leading: bool,
    trailing_syntax: String,
}

impl PathComponent {
    fn at(input: &str, cursor: usize, value: CompletionReplacementRange) -> Option<Option<Self>> {
        let start = char_to_byte(input, value.start);
        let end = char_to_byte(input, value.end);
        let cursor_byte = char_to_byte(input, cursor).checked_sub(start)?;
        let raw = &input[start..end];
        if !raw.get(cursor_byte..)?.contains('/') {
            return None;
        }
        let inherited = shell_path::inherited_completion_quote(input, value.start);
        // An inherited quote must participate in decoding the search query,
        // but it belongs to the option name and is outside the editable span.
        let raw_query = match inherited {
            Some(quote) => format!("{quote}{}", &raw[..cursor_byte]),
            None => raw[..cursor_byte].to_owned(),
        };
        Some(
            Self::literal_component(raw, cursor_byte, inherited).map(|(component, separator)| {
                Self {
                    range: CompletionReplacementRange {
                        start: value.start + raw[..component.start].chars().count(),
                        end: value.start + raw[..separator].chars().count(),
                    },
                    raw_query,
                    quote: component.quote,
                    leading: component.leading,
                    trailing_syntax: raw[component.end..separator].to_owned(),
                }
            }),
        )
    }

    // Scan a tolerant literal word. Match a decoded separator to its source
    // spelling (including an escaped slash), and replace only the contiguous
    // content inside one quote context. Mixed quoting within a component or
    // a live expansion makes the edit ambiguous.
    fn literal_component(
        raw: &str,
        cursor: usize,
        mut quote: Option<char>,
    ) -> Option<(LiteralComponent, usize)> {
        let mut chars = raw.char_indices().peekable();
        let mut component: Option<LiteralComponent> = None;
        let mut leading = true;
        let mut changed_quote = false;
        let mut mixed_quotes = false;
        while let Some((start, ch)) = chars.next() {
            if ch == '\\' && quote != Some('\'') && chars.next_if(|(_, ch)| *ch == '\n').is_some() {
                if start < cursor && cursor < start + 2 {
                    return None;
                }
                continue;
            }
            let escaped = ch == '\\'
                && chars
                    .peek()
                    .is_some_and(|(_, next)| shell_path::is_literal_escape(quote, *next));
            let (offset, literal) = if escaped {
                chars.next()?
            } else if Some(ch) == quote || quote.is_none() && matches!(ch, '\'' | '"') {
                quote = if quote.is_none() { Some(ch) } else { None };
                changed_quote |= component.is_some();
                continue;
            } else {
                if (quote != Some('\'') && ch == '$')
                    || (quote.is_none() && matches!(ch, '*' | '?' | '[' | '{' | '}' | '(' | ')'))
                {
                    return None;
                }
                (start, ch)
            };
            let end = offset + literal.len_utf8();
            if start < cursor && cursor < end {
                return None;
            }
            if literal == '/' {
                if cursor < end {
                    let component = component?;
                    return (!mixed_quotes && cursor >= component.start)
                        .then_some((component, start));
                }
                component = None;
                changed_quote = false;
                mixed_quotes = false;
                leading = false;
                continue;
            }
            match &mut component {
                None => {
                    component = Some(LiteralComponent {
                        start,
                        end,
                        quote,
                        leading,
                    })
                }
                Some(component) => {
                    component.end = end;
                    mixed_quotes |= changed_quote;
                }
            }
        }
        None
    }

    pub(super) fn raw_query(&self) -> &str {
        &self.raw_query
    }

    pub(crate) fn query(&self) -> String {
        shell_path::decode_literal_word(&self.raw_query)
    }

    pub(crate) fn prepare(
        &self,
        candidates: Vec<Candidate>,
        source: &str,
        range: CompletionReplacementRange,
    ) -> (Vec<Candidate>, PathComponentEdits) {
        let prefix = slice_chars(source, range.start, self.range.start);
        let suffix = slice_chars(source, self.range.end, range.end);
        use skim::SkimItem;
        let mut insertions = HashMap::new();
        let candidates: Vec<_> = candidates
            .into_iter()
            .map(|candidate| {
                if !is_directory(&candidate) {
                    return shell_path::prepare_tab_candidates_for_range(
                        vec![candidate],
                        source,
                        range,
                    )
                    .pop()
                    .expect("one candidate");
                }
                let path = candidate.get_display_name().trim_end_matches('/');
                let name = path.rsplit('/').next().unwrap_or(path);
                let name = if self.leading && name.starts_with('-') {
                    Cow::Owned(format!("./{name}"))
                } else {
                    Cow::Borrowed(name)
                };
                let fragment =
                    shell_path::encode_fragment(&name, self.quote) + &self.trailing_syntax;
                // The chooser returns insertion text. Keep the resulting word
                // as its identity and associate it with the narrower edit.
                let insertion = format!("{prefix}{fragment}{suffix}");
                insertions.insert(insertion.clone(), fragment);
                Candidate::Prepared {
                    candidate: Box::new(candidate),
                    insertion,
                }
            })
            .collect();
        // A provider and a directory can produce exactly the same shell word.
        // Keep the provider's choice in that case, with its whole-word caret.
        for candidate in &candidates {
            if let Candidate::Prepared {
                candidate,
                insertion,
            } = candidate
                && !is_directory(candidate)
            {
                insertions.remove(insertion);
            }
        }
        let candidates = candidates.into_iter().filter(|candidate| {
            !matches!(candidate, Candidate::Prepared { candidate, .. } if is_directory(candidate))
                || insertions.contains_key(candidate.output().as_ref())
        }).collect();
        (
            candidates,
            PathComponentEdits {
                range: self.range,
                insertions,
            },
        )
    }
}

struct LiteralComponent {
    start: usize,
    end: usize,
    quote: Option<char>,
    leading: bool,
}

fn is_directory(candidate: &Candidate) -> bool {
    match candidate {
        Candidate::HomePath(path) => is_directory(path),
        Candidate::File { is_dir, .. } => *is_dir,
        _ => false,
    }
}

pub(crate) struct PathComponentEdits {
    range: CompletionReplacementRange,
    insertions: HashMap<String, String>,
}

impl PathComponentEdits {
    pub(crate) fn resolve(
        &self,
        choice: String,
        format_start: usize,
        default: CompletionReplacementRange,
    ) -> (CompletionReplacementRange, String) {
        match self.insertions.get(&choice) {
            Some(fragment) => (
                CompletionReplacementRange {
                    start: default.start + (self.range.start - format_start),
                    end: default.start + (self.range.end - format_start),
                },
                fragment.clone(),
            ),
            None => (default, choice),
        }
    }
}

impl IntegratedCompletionEngine {
    pub(super) fn path_component_at(
        &self,
        request: &CompletionRequest,
        target: &ParsedCommandLine,
        range: Option<CompletionReplacementRange>,
        argument_type: Option<&ArgumentType>,
    ) -> Option<Option<PathComponent>> {
        let range = range?;
        if request.cursor_pos >= range.end
            || !matches!(
                target.completion_context,
                parser::CompletionContext::Argument { .. }
                    | parser::CompletionContext::OptionValue { .. }
                    | parser::CompletionContext::SubCommand
                    | parser::CompletionContext::Command
            )
        {
            return None;
        }
        if !matches!(
            argument_type,
            None | Some(
                ArgumentType::File { .. }
                    | ArgumentType::Directory
                    | ArgumentType::Dynamic { .. }
                    | ArgumentType::Command
                    | ArgumentType::CommandWithArgs
            )
        ) {
            return None;
        }
        PathComponent::at(request.input, request.cursor_pos, range)
    }

    pub(super) fn directory_component_candidates(
        &self,
        component: &PathComponent,
        current_dir: &Path,
        target: &ParsedCommandLine,
    ) -> Vec<EnhancedCandidate> {
        directory_matches(
            component.raw_query(),
            &component.query(),
            &self.filesystem_context(current_dir).for_cursor(target),
        )
        .into_iter()
        .map(|candidate| self.convert_to_enhanced_candidate(candidate))
        .collect()
    }
}

pub(super) fn directory_matches(
    raw_query: &str,
    query: &str,
    filesystem: &FileSystemContext,
) -> Vec<CompletionCandidate> {
    let parent = query
        .rsplit_once('/')
        .map_or("", |(parent, _)| &query[..=parent.len()]);
    FileSystemGenerator::directory_candidates(raw_query, Some(filesystem))
        .unwrap_or_default()
        .into_iter()
        .map(|mut candidate| {
            // Lookup normalizes parent components. Keep their original
            // spelling for matching in the selector.
            let name = candidate
                .text
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or_default();
            candidate.text = format!("{parent}{name}");
            candidate
        })
        .collect()
}
