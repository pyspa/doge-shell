//! Git's global `-C` options select the cwd shared by TAB, cached ghost
//! providers and filesystem candidates. Resolve source words without executing
//! shell syntax, and stop at the cursor or the first subcommand.
use super::*;
use crate::completion::shell_path::decode_literal_word;

impl IntegratedCompletionEngine {
    /// Share TAB's lookup context with the REPL's cheap path-only fallback.
    pub(crate) fn filesystem_context_for_input<'a>(
        &self,
        input: &'a str,
        cursor: usize,
        current_dir: &Path,
    ) -> Option<(FileSystemContext, GenericCompletion, &'a str)> {
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        let (target, directory) = self.completion_target(&parsed, current_dir)?;
        let range = completion_replacement_range(input, cursor, &target)?;
        let start = super::super::command_segment::char_to_byte(input, range.start);
        let end = super::super::command_segment::char_to_byte(input, range.end);
        Some((
            self.filesystem_context(&directory),
            self.generic_completion(&target),
            &input[start..end],
        ))
    }

    pub(crate) fn command_search_context(
        &self,
        input: &str,
        cursor: usize,
        cwd: &Path,
    ) -> (crate::completion::scoped_path::CompletionSearchPath, bool) {
        use crate::completion::parser::assignment_words;
        use crate::completion::scoped_path::{CompletionSearchPath, command_search_path};
        // Follow the original argv0 position. Alias-fixed arguments and
        // wrapped commands do not own the outer command's assignments.
        let source = parser::CommandLineParser::new()
            .parse(
                input,
                crate::completion::command_segment::char_to_byte(input, cursor),
            )
            .source;
        let Some(source) =
            source.filter(|source| !source.suppressed && source.cursor_word == source.command_word)
        else {
            return (CompletionSearchPath::Session, false);
        };
        (
            command_search_path(&source, &self.environment.read(), cwd),
            assignment_words(&source).next().is_some(),
        )
    }

    pub(crate) fn generic_completion_at(&self, input: &str, cursor: usize) -> GenericCompletion {
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        self.generic_completion(&self.dynamic_provider_target(&parsed))
    }

    /// Resolve wrappers once and share the same eligibility and cwd between
    /// Tab, cached ghost candidates and the REPL's filesystem fallback.
    pub(super) fn completion_target<'a>(
        &self,
        parsed: &'a ParsedCommandLine,
        current_dir: &'a Path,
    ) -> Option<(Cow<'a, ParsedCommandLine>, Cow<'a, Path>)> {
        if parsed
            .source
            .as_ref()
            .is_some_and(|source| source.suppressed)
        {
            return None;
        }
        let target = self.dynamic_provider_target(parsed);
        if target.completion_context == parser::CompletionContext::Exhausted {
            return None;
        }
        let steps = self.git_directory_steps(&target);
        if steps.is_empty() {
            return Some((target, Cow::Borrowed(current_dir)));
        }
        let mut filesystem = self.filesystem_context(current_dir);
        apply_git_directory_steps(&mut filesystem, steps)?;
        Some((target, Cow::Owned(filesystem.current_dir().to_path_buf())))
    }

    pub(super) fn git_directory_steps(&self, target: &ParsedCommandLine) -> Vec<(String, bool)> {
        // Redirection is performed by the shell, before Git changes cwd.
        let Some(source) = target
            .source
            .as_ref()
            .filter(|source| target.command == "git" && !source.cursor_follows_redirect())
        else {
            return Vec::new();
        };
        let db = self.command_completion.lock();
        let Some(definition) = db.get_command("git") else {
            return Vec::new();
        };
        let mut words = source
            .argv()
            .take_while(|(i, _)| *i < source.cursor_word)
            .map(|(_, word)| word);
        let mut steps = Vec::new();
        while let Some(word) = words.next() {
            let option = decode_literal_word(word);
            if let Some(attached_path) = option.strip_prefix("-C") {
                let (path, home_expansion) = if attached_path.is_empty() {
                    let Some(value) = words.next() else { break };
                    (
                        decode_literal_word(value),
                        value == "~" || value.starts_with("~/"),
                    )
                } else {
                    (attached_path.to_string(), false)
                };
                // `-C ''` intentionally leaves the current directory alone.
                if !path.is_empty() {
                    steps.push((path, home_expansion));
                }
            } else if let Some(option) = definition
                .global_options
                .iter()
                .find(|o| o.matches_name(&option))
            {
                if option.takes_separate_value() {
                    words.next();
                }
            } else if option.starts_with('-') {
                // Attached/inline values occupy one word. Never interpret a
                // `-C` inside a config value as another directory option.
                continue;
            } else {
                break;
            }
        }
        steps
    }
}

pub(super) fn apply_git_directory_steps(
    filesystem: &mut FileSystemContext,
    steps: Vec<(String, bool)>,
) -> Option<()> {
    for (path, home_expansion) in steps {
        let next = filesystem.lookup_directory(&path, home_expansion);
        if !next.is_dir() {
            return None;
        }
        filesystem.set_current_dir(next);
    }
    Some(())
}
