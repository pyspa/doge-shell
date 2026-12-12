//! Git global options select the repository and filesystem lookup locations
//! shared by TAB and ghost providers. Resolve source words without executing
//! shell syntax, and stop at the cursor or the first subcommand.
use super::dynamic_dispatch::EnvPrefix;
use super::*;
use crate::completion::dynamic::GitTarget;
use crate::completion::shell_path::{decode_literal_word, is_literal_path_word};

mod environment;

pub(super) struct CompletionDirectory<'a> {
    files: Cow<'a, Path>,
    git_target: Option<GitTarget>,
}

impl CompletionDirectory<'_> {
    pub(super) fn request<'a>(
        &'a self,
        input: &'a str,
        max_results: usize,
        cursor: usize,
    ) -> CompletionRequest<'a> {
        CompletionRequest {
            git_target: self.git_target.as_ref(),
            ..CompletionRequest::new(input, &self.files, max_results, cursor)
        }
    }
}

impl IntegratedCompletionEngine {
    /// Share TAB's lookup context with the REPL's cheap path-only fallback.
    pub(crate) fn filesystem_context_for_input<'a>(
        &self,
        input: &'a str,
        cursor: usize,
        current_dir: &Path,
    ) -> Option<(FileSystemContext, GenericCompletion, &'a str)> {
        self.filesystem_context_for_source(&CompletionInput::new(input, cursor), current_dir)
    }

    pub(crate) fn filesystem_context_for_source<'a>(
        &self,
        source: &CompletionInput<'a>,
        current_dir: &Path,
    ) -> Option<(FileSystemContext, GenericCompletion, &'a str)> {
        let input = source.text();
        let cursor = source.cursor();
        let parsed = self.convert_to_parsed_command_line(input, cursor);
        let (target, directory) = self.completion_target(&parsed, current_dir)?;
        let range = source.replacement_range(&target)?;
        let start = super::super::command_segment::char_to_byte(input, range.start);
        let end = super::super::command_segment::char_to_byte(input, range.end);
        Some((
            self.filesystem_context(&directory.files)
                .for_cursor(&target),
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
    ) -> Option<(Cow<'a, ParsedCommandLine>, CompletionDirectory<'a>)> {
        if parsed
            .source
            .as_ref()
            .is_some_and(|source| source.suppressed)
        {
            return None;
        }
        let (target, prefixes) = self.provider_target_with_env(parsed);
        if target.completion_context == parser::CompletionContext::Exhausted {
            return None;
        }
        let steps = self.git_directory_steps(&target, parsed, &prefixes)?;
        let mut directory = CompletionDirectory {
            files: Cow::Borrowed(current_dir),
            git_target: None,
        };
        if !steps.is_empty() {
            let mut filesystem = self.filesystem_context(current_dir);
            let git = steps.apply(&mut filesystem)?;
            if git.git_dir.is_some() || git.work_tree.is_some() {
                directory.git_target = Some(git);
            }
            directory.files = Cow::Owned(filesystem.current_dir().to_owned());
        }
        Some((target, directory))
    }

    pub(super) fn git_directory_steps(
        &self,
        target: &ParsedCommandLine,
        outer: &ParsedCommandLine,
        prefixes: &[EnvPrefix<'_>],
    ) -> Option<GitDirectorySteps> {
        let mut steps = GitDirectorySteps::default();
        // The shell finds argv0 and opens redirects before Git changes cwd.
        let Some(source) = target.source.as_ref().filter(|source| {
            source.cursor_word > source.command_word && !source.cursor_follows_redirect()
        }) else {
            return Some(steps);
        };
        // Other commands can declare Git providers (gwt, gpr --base, ...).
        // They share selectors but do not parse Git's global options.
        if target.command != "git"
            && !matches!(argument_type_for_completion_context(&self.command_completion.lock(), target),
                Some(ArgumentType::Dynamic { provider, .. }) if provider.starts_with("git."))
        {
            return Some(steps);
        }
        let mut selectors =
            environment::GitEnvironment::from_command(outer, &self.environment.read());
        let db = self.command_completion.lock();
        if !prefixes.is_empty() {
            let options: Vec<_> = db.get_command("env")?.global_options.iter().collect();
            for prefix in prefixes {
                selectors.apply_env(prefix, &options, &mut steps)?;
            }
        }
        let Some(definition) = db.get_command("git").filter(|_| target.command == "git") else {
            selectors.fill_missing(&mut steps)?;
            return Some(steps);
        };
        let globals: Vec<_> = definition.global_options.iter().collect();
        let mut words = source
            .argv()
            .take_while(|(i, _)| *i < source.cursor_word)
            .map(|(_, w)| w);
        while let Some(raw) = words.next() {
            let word = decode_literal_word(raw);
            if !word.starts_with('-') || word == "--" {
                break;
            }
            // The active word may itself be the value. Only apply completed
            // options, and never treat the value of -c as a path selector.
            let separate = super::super::context::OptionWord::visit(&word, &globals, |_, _| {})
                .is_some_and(|option| option.takes_separate_value());
            let (name, value) = if separate {
                let Some(value) = words.next() else { break };
                if !matches!(word.as_str(), "-C" | "--git-dir" | "--work-tree") {
                    continue;
                }
                (
                    word.as_str(),
                    GitPath::literal(value, decode_literal_word(value), true)?,
                )
            } else if let Some(path) = word.strip_prefix("-C").filter(|s| !s.is_empty()) {
                ("-C", GitPath::literal(raw, path.to_owned(), false)?)
            } else if let Some((name @ ("--git-dir" | "--work-tree"), path)) = word.split_once('=')
            {
                (name, GitPath::literal(raw, path.to_owned(), false)?)
            } else {
                continue;
            };
            match name {
                "-C" if !value.path.is_empty() => steps.changes.push(value),
                "--git-dir" => steps.git_dir = Some(value),
                "--work-tree" => steps.work_tree = Some(value),
                _ => {}
            }
        }
        // Values of Git's global path options are relative to -C. An earlier
        // work-tree must not change the base for editing another global path.
        if target.subcommand_path.is_empty()
            && matches!(
                target.completion_context,
                parser::CompletionContext::OptionValue { .. }
            )
        {
            steps.work_tree = None;
            steps.git_dir = None;
        } else {
            selectors.fill_missing(&mut steps)?;
        }
        Some(steps)
    }
}

struct GitPath {
    path: String,
    expand_home: bool,
}

impl GitPath {
    fn literal(raw: &str, path: String, separate: bool) -> Option<Self> {
        is_literal_path_word(raw, None).then(|| Self {
            path,
            expand_home: separate && (raw == "~" || raw.starts_with("~/")),
        })
    }
}

#[derive(Default)]
pub(super) struct GitDirectorySteps {
    changes: Vec<GitPath>,
    git_dir: Option<GitPath>,
    work_tree: Option<GitPath>,
}

impl GitDirectorySteps {
    fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.git_dir.is_none() && self.work_tree.is_none()
    }

    /// -C steps are sequential. Both explicit paths are relative to the final
    /// invocation directory even if written before -C.
    pub(super) fn apply(self, filesystem: &mut FileSystemContext) -> Option<GitTarget> {
        for step in self.changes {
            let next = filesystem.lookup_directory(&step.path, step.expand_home);
            if !next.is_dir() {
                return None;
            }
            filesystem.set_current_dir(next);
        }
        let mut cwd = filesystem.current_dir().to_owned();
        if self.git_dir.is_some() || self.work_tree.is_some() {
            cwd = cwd.canonicalize().ok()?;
        }
        let resolve = |step: GitPath| {
            if step.path.is_empty() {
                return None;
            }
            filesystem
                .lookup_directory(&step.path, step.expand_home)
                .canonicalize()
                .ok()
        };
        let git_dir = match self.git_dir {
            Some(path) => Some(resolve(path)?),
            None => None,
        };
        let work_tree = match self.work_tree {
            Some(path) => Some(resolve(path)?),
            None => None,
        };
        if let Some(tree) = &work_tree {
            if !tree.is_dir() {
                return None;
            }
            // Git preserves the relative prefix inside the selected tree.
            if !cwd.starts_with(tree) {
                filesystem.set_current_dir(tree.clone());
            }
        }
        Some(GitTarget {
            cwd,
            git_dir,
            work_tree,
        })
    }
}
