//! REPL suggestions backed by shell command names and filesystem listings.
//! Resolve the active input region and environment before handing display and
//! acceptance back to the editor.

use crate::completion::generators::filesystem::{
    FileSystemContext, file_name_matches_extension_filters, normalize_extension_filters,
};
use crate::completion::integrated::{CompletionInput, GenericCompletion};
use crate::completion::path::path_completion_prefix_for_shell_token_filtered;
use crate::completion::shell_path::{decode_literal_word, escape_unquoted};
use crate::completion::shell_token::{self, SeparatorMode};
use crate::environment::Environment;
use crate::input::Input;
use crate::parser::{Rule, ShellParser};
use crate::suggestion::{SuggestionSource, SuggestionState};
use parking_lot::RwLock;
use pest::Parser;
use pest::iterators::Pair;
use std::sync::Arc;

const MCP_FORM_SUGGESTIONS: &[&str] =
    &["mcp-add-stdio", "mcp-add-http", "mcp-add-sse", "mcp-clear"];
#[cfg(test)]
mod tests;

pub(super) fn automatic_shell_region(input: &str) -> bool {
    automatic_shell_region_for(&CompletionInput::at_end(input))
}

pub(super) fn automatic_shell_region_for(source: &CompletionInput<'_>) -> bool {
    use crate::ai_task_input::{TabAction, tab_action};
    use crate::completion::command_segment::{CompletionScope, completion_scope};
    use crate::completion::integrated::{ParameterWord, parameter_word_at_cursor};
    let input = source.text();
    let cursor = source.cursor();
    if completion_scope(input, input.len()) != CompletionScope::Outer
        || !matches!(tab_action(input, cursor), TabAction::Shell)
    {
        return false;
    }
    match parameter_word_at_cursor(input, cursor) {
        ParameterWord::Inside => false,
        // Append-only history can continue after a closed expansion, while
        // ordinary completion still protects the containing shell word.
        ParameterWord::Outside => true,
        ParameterWord::None => source.token_range().is_some(),
    }
}

pub(super) fn filesystem_suggestion(
    repl: &super::Repl<'_>,
    source: &CompletionInput<'_>,
    current_dir: &std::path::Path,
) -> Option<String> {
    use crate::completion::scoped_path::CompletionSearchPath;

    let engine = &repl.completion_ui.integrated_completion;
    let input = source.text();
    let (filesystem, policy, token) = engine.filesystem_context_for_source(source, current_dir)?;
    let (search, env_prefix) = if policy == GenericCompletion::Command {
        engine.command_search_context(input, source.cursor(), filesystem.current_dir())
    } else {
        (CompletionSearchPath::Session, false)
    };
    let session_path = matches!(search, CompletionSearchPath::Session);
    if policy == GenericCompletion::Command
        && let Some(full) = session_command_suggestion(repl.shell, input, token, env_prefix)
    {
        return Some(full);
    }
    if let CompletionSearchPath::Override(paths) = search
        && !decode_literal_word(token).contains('/')
    {
        let (names, _) = engine.runtime().scoped_path_names(&paths, false)?;
        if let Some(full) = scoped_path_suggestion(repl.shell, input, token, &names) {
            return Some(full);
        }
    }
    if matches!(
        policy,
        GenericCompletion::Command | GenericCompletion::ExternalCommand
    ) && decode_literal_word(token).contains('/')
    {
        let prefix = input.strip_suffix(token)?;
        let candidate = repl.completion_ui.executable_ghost.suggest(
            repl.input.edit_revision(),
            token,
            &filesystem,
        )?;
        return Some(format!("{prefix}{candidate}"));
    }
    completion_suggestion(&repl.input, input, token, &filesystem, &policy, |word| {
        if !session_path {
            return None;
        }
        let allow_aliases = word == decode_literal_word(word);
        path_command_suggestion(
            &repl.shell.environment,
            input,
            word,
            filesystem.current_dir(),
            |env, name| {
                !env_prefix
                    || ((!allow_aliases || !env.variable_state.alias.contains_key(name))
                        && !crate::completion::session_commands::rejects_env_prefix(
                            repl.shell, name,
                        ))
            },
        )
    })
    .map(|suggestion| suggestion.full)
}

fn session_command_suggestion(
    shell: &crate::shell::Shell,
    input: &str,
    token: &str,
    env_prefix: bool,
) -> Option<String> {
    use skim::SkimItem;

    let word = literal_command_word(token)?;
    let prefix = decode_literal_word(word);
    if prefix.contains('/') || prefix.is_empty() {
        return None;
    }
    let names = crate::completion::session_commands::session_command_names(
        shell,
        word == prefix,
        env_prefix,
        |name| {
            name.len() > prefix.len()
                && name.starts_with(&prefix)
                && !name.chars().any(char::is_control)
        },
    );
    let name = names.iter().map(|candidate| candidate.output()).min()?;
    Some(format!("{input}{}", escape_unquoted(&name[prefix.len()..])))
}

pub(super) fn completion_suggestion(
    input_state: &Input,
    input: &str,
    token: &str,
    filesystem: &FileSystemContext,
    policy: &GenericCompletion,
    command_suggestion: impl FnOnce(&str) -> Option<WordCompletion>,
) -> Option<SuggestionState> {
    if input.is_empty()
        || input_state.cursor() != input_state.len()
        || matches!(
            policy,
            GenericCompletion::DeclaredValues
                | GenericCompletion::OptionName
                | GenericCompletion::SubcommandName
        )
    {
        return None;
    }
    let mut full = None;
    if matches!(
        policy,
        GenericCompletion::Command | GenericCompletion::ExternalCommand
    ) && let Some(word) = literal_command_word(token)
    {
        full = command_suggestion(word).map(|completion| completion.full);
    }
    let full = full
        .or_else(|| {
            let prefix = input.strip_suffix(token)?;
            let candidate = path_candidate(token, policy, filesystem)?;
            Some(format!("{prefix}{candidate}"))
        })
        .or_else(|| mcp_form_completion(input))?;
    Some(SuggestionState {
        full,
        source: SuggestionSource::Completion,
    })
}

fn scoped_path_suggestion(
    shell: &crate::shell::Shell,
    input: &str,
    token: &str,
    names: &[String],
) -> Option<String> {
    let word = literal_command_word(token)?;
    let prefix = decode_literal_word(word);
    let start = names.partition_point(|name| name.as_str() <= prefix.as_str());
    let name = names[start..]
        .iter()
        .take_while(|name| name.starts_with(&prefix))
        .find(|name| {
            !name.chars().any(char::is_control)
                && crate::completion::session_commands::scoped_external_name(
                    shell,
                    name,
                    word == prefix,
                )
        })?;
    Some(format!("{input}{}", escape_unquoted(&name[prefix.len()..])))
}

fn path_command_suggestion(
    environment: &Arc<RwLock<Environment>>,
    input: &str,
    raw_prefix: &str,
    cwd: &std::path::Path,
    eligible: impl Fn(&Environment, &str) -> bool,
) -> Option<WordCompletion> {
    let prefix = decode_literal_word(raw_prefix);
    if prefix.contains('/') || prefix.starts_with('~') || prefix.contains('$') {
        return None;
    }
    let env = environment.read();
    let name = env.search_prefix_extension(&prefix, cwd, |name| eligible(&env, name))?;
    if name.chars().any(char::is_control) {
        return None;
    }
    let remaining = name
        .strip_prefix(&prefix)
        .filter(|suffix| !suffix.is_empty())?;
    // Keep the typed spelling, including a literal '#' within the word.
    Some(WordCompletion {
        full: format!("{input}{}", escape_unquoted(remaining)),
    })
}

fn literal_command_word(token: &str) -> Option<&str> {
    let pair = ShellParser::parse(Rule::commands, token).ok()?.next()?;
    trailing_literal_command_word(pair, token.len())
}

fn trailing_literal_command_word(mut pair: Pair<'_, Rule>, end: usize) -> Option<&str> {
    while pair.as_span().end() == end {
        match pair.as_rule() {
            Rule::commands
            | Rule::and_or_list
            | Rule::command
            | Rule::pipe_command
            | Rule::simple_command => {
                pair = pair.into_inner().next_back()?;
            }
            Rule::argv0 => {
                // Match the complete argv0, including any adjacent parts.
                // A leading unquoted tilde belongs to path expansion.
                let mut parts = pair.into_inner().next()?.into_inner();
                let word = parts.next()?;
                let raw = word.as_str();
                return (word.as_rule() == Rule::word
                    && parts.next().is_none()
                    && !raw.starts_with('~'))
                .then_some(raw);
            }
            _ => break,
        }
    }
    None
}

/// Legacy path-only entry point. The interactive REPL supplies its resolved
/// request context to `complete_argument_word_in_context` instead.
pub fn complete_argument_word(
    environment: &Arc<RwLock<Environment>>,
    input: &str,
    span: &pest::Span<'_>,
    word: &str,
) -> Option<String> {
    let filesystem = FileSystemContext::new(
        &std::env::current_dir().ok()?,
        environment.read().lookup_variable("HOME"),
    );
    complete_argument_word_in_context(&filesystem, input, span, word)
}

fn complete_argument_word_in_context(
    filesystem: &FileSystemContext,
    input: &str,
    span: &pest::Span<'_>,
    _word: &str,
) -> Option<String> {
    complete_path_for_span(input, span.start(), span.end(), false, filesystem)
        .map(|completion| completion.full)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WordCompletion {
    pub(super) full: String,
}

pub(super) fn complete_path_for_span(
    input: &str,
    span_start: usize,
    span_end: usize,
    only_dirs: bool,
    filesystem: &FileSystemContext,
) -> Option<WordCompletion> {
    let token = shell_token_for_byte_span(input, span_start, span_end)?;
    let policy = if only_dirs {
        GenericCompletion::Directory
    } else {
        GenericCompletion::Files
    };
    let candidate = path_candidate(&token.raw, &policy, filesystem)?;
    Some(WordCompletion {
        full: replace_range(input, token.byte_start, token.byte_end, &candidate),
    })
}

fn path_candidate(
    token: &str,
    policy: &GenericCompletion,
    filesystem: &FileSystemContext,
) -> Option<String> {
    let explicit = decode_literal_word(token).contains('/');
    let home = token.starts_with("~/");
    let extensions = match policy {
        GenericCompletion::FileExtensions(values) => Some(normalize_extension_filters(values)),
        _ => None,
    };
    let candidate =
        path_completion_prefix_for_shell_token_filtered(token, Some(filesystem), |path| {
            if path.ends_with('/') {
                return *policy != GenericCompletion::ExternalCommand || explicit;
            }
            match policy {
                GenericCompletion::Directory => false,
                GenericCompletion::Command | GenericCompletion::ExternalCommand => {
                    explicit
                        && crate::environment::is_executable_file(
                            &filesystem.lookup_directory(path, home),
                        )
                }
                _ => extensions
                    .as_deref()
                    .is_none_or(|filters| file_name_matches_extension_filters(path, filters)),
            }
        })
        .ok()
        .flatten()?;
    candidate
        .strip_prefix(token)
        .filter(|suffix| !suffix.is_empty())?;
    Some(candidate)
}

fn shell_token_for_byte_span(
    input: &str,
    span_start: usize,
    span_end: usize,
) -> Option<shell_token::ShellTokenSpan> {
    shell_token::tokenize(input, SeparatorMode::CompletionRange)
        .into_iter()
        .find(|token| token.byte_start <= span_start && span_end <= token.byte_end)
}

/// An incomplete, leading Lisp function name has its own fixed suggestions.
pub(super) fn mcp_form_suggestion(input: &str) -> Option<String> {
    input
        .trim_start_matches(crate::parser::check::SHELL_WHITESPACE)
        .starts_with('(')
        .then(|| mcp_form_completion(input))
        .flatten()
}

pub fn mcp_form_completion(input: &str) -> Option<String> {
    let trimmed = input.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    let head = trimmed.trim_start_matches(crate::parser::check::SHELL_WHITESPACE);
    let token = head.strip_prefix('(').map_or(head, |form| {
        form.trim_start_matches(crate::parser::check::SHELL_WHITESPACE)
    });
    if !token.starts_with("mcp-") {
        return None;
    }
    for candidate in MCP_FORM_SUGGESTIONS {
        if candidate.starts_with(token) && candidate.len() > token.len() {
            let suffix = &candidate[token.len()..];
            let mut output = trimmed.to_string();
            output.push_str(suffix);
            if trimmed.len() < input.len() {
                output.push_str(&input[trimmed.len()..]);
            }
            return Some(output);
        }
    }
    None
}

pub fn trailing_symbol(input: &str) -> &str {
    let boundary = input
        .rfind(|c: char| c.is_whitespace() || matches!(c, '(' | ')'))
        .map(|idx| idx + input[idx..].chars().next().unwrap().len_utf8())
        .unwrap_or(0);
    &input[boundary..]
}

pub fn replace_range(input: &str, start: usize, end: usize, replacement: &str) -> String {
    let mut result = String::with_capacity(input.len() + replacement.len());
    result.push_str(&input[..start]);
    result.push_str(replacement);
    result.push_str(&input[end..]);
    result
}

pub(crate) fn next_word_chunk(prefix: &str, suffix: &str) -> Option<String> {
    use crate::parser::check::SHELL_WHITESPACE;

    if suffix.is_empty() {
        return None;
    }

    let full = format!("{prefix}{suffix}");
    let parsed = ShellParser::parse(Rule::completion_scan, &full)
        .ok()?
        .next()?;
    let boundary = prefix.len();
    let Some(item) = parsed.into_inner().find(|item| {
        item.as_span().end() > boundary
            && !matches!(item.as_rule(), Rule::EOI | Rule::line_continuation)
    }) else {
        return Some(suffix.to_owned());
    };
    if item.as_rule() == Rule::comment {
        return None;
    }
    let end = item.as_span().end();
    let separator = full[end..]
        .chars()
        .next()
        .filter(|ch| SHELL_WHITESPACE.contains(ch))
        .map_or(0, char::len_utf8);
    Some(full[boundary..end + separator].to_owned())
}
