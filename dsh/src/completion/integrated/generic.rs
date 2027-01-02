//! Eligibility for generic candidate sources after resolving the cursor context.
use super::*;
use crate::completion::context::abbr::{AbbrOperand, abbr_operand};
use crate::completion::generators::subcommand::SubCommandGenerator;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum GenericCompletion {
    Files,
    Directory,
    FileExtensions(Vec<String>),
    Command,
    ExternalCommand,
    DeclaredValues,
    OptionName,
    SubcommandName,
}

impl GenericCompletion {
    pub(crate) fn owns_candidates(&self) -> bool {
        matches!(
            self,
            Self::Directory
                | Self::FileExtensions(_)
                | Self::DeclaredValues
                | Self::ExternalCommand
        )
    }
}

// Mixed targets such as git.checkout_target can also be working-tree paths.
fn provider_owns_values(provider: &str, parsed: &ParsedCommandLine, option_value: bool) -> bool {
    let command = parsed.command.as_str();
    let path = &parsed.subcommand_path;
    match provider {
        "cargo.package"
        | "cargo.bin"
        | "cargo.example"
        | "cargo.test"
        | "cargo.bench"
        | "cargo.feature"
        | "cargo.installed_binary" => true,
        "git.remote_branch" | "git.push_branch" => true,
        "git.remote" => command == "git" && path.first().is_some_and(|name| name == "remote"),
        "systemctl.unit" => {
            command == "systemctl"
                && path.first().is_some_and(|name| name == "start")
                && !Path::new(&parsed.completion_query()).is_absolute()
        }
        "shell.job" | "shell.chat_task" | "git.branch" | "rg.file_type" => true,
        "git.revision" => option_value,
        "shell.env_var" => command == "unset",
        "shell.alias" => command == "unalias",
        _ => false,
    }
}

impl IntegratedCompletionEngine {
    pub(super) fn generic_completion(&self, parsed: &ParsedCommandLine) -> GenericCompletion {
        use parser::CompletionContext;

        if git_revision_only(parsed)
            || abbr_operand(parsed).is_some_and(|operand| !matches!(operand, AbbrOperand::Free))
        {
            return GenericCompletion::DeclaredValues;
        }
        let option_value = matches!(
            parsed.completion_context,
            CompletionContext::OptionValue { .. }
        );
        match self.argument_type_for_completion_context(parsed) {
            Some(ArgumentType::Directory) => GenericCompletion::Directory,
            Some(ArgumentType::File {
                extensions: Some(values),
            }) => GenericCompletion::FileExtensions(values),
            Some(
                ArgumentType::Choice(_)
                | ArgumentType::Number
                | ArgumentType::Regex
                | ArgumentType::Environment
                | ArgumentType::Process
                | ArgumentType::User
                | ArgumentType::Group
                | ArgumentType::Signal
                | ArgumentType::Interface,
            ) => GenericCompletion::DeclaredValues,
            // Free positional strings can still benefit from command-specific
            // fallback. A typed option value must not turn into a file on a miss.
            Some(ArgumentType::String | ArgumentType::Url) if option_value => {
                GenericCompletion::DeclaredValues
            }
            Some(ArgumentType::Dynamic { provider, .. })
                if provider == "git.alias"
                    && parsed.command == "git"
                    && parsed.subcommand_path.is_empty() =>
            {
                GenericCompletion::SubcommandName
            }
            Some(ArgumentType::Dynamic { provider, .. })
                if provider_owns_values(&provider, parsed, option_value) =>
            {
                GenericCompletion::DeclaredValues
            }
            Some(ArgumentType::Command | ArgumentType::CommandWithArgs) => {
                GenericCompletion::ExternalCommand
            }
            None if matches!(
                parsed.completion_context,
                CompletionContext::Argument { arg_index: 0, .. }
            ) && self
                .command_completion
                .lock()
                .get_command(&parsed.command)
                .is_some_and(|definition| {
                    SubCommandGenerator::has_argument_fallback(definition, parsed)
                }) =>
            {
                GenericCompletion::SubcommandName
            }
            _ => match parsed.completion_context {
                CompletionContext::Command => GenericCompletion::Command,
                CompletionContext::Exhausted => GenericCompletion::DeclaredValues,
                CompletionContext::ShortOption | CompletionContext::LongOption => {
                    GenericCompletion::OptionName
                }
                _ => GenericCompletion::Files,
            },
        }
    }
}

impl IntegratedCompletionEngine {
    pub(crate) fn restricted_abbr_at(&self, source: &CompletionInput<'_>) -> bool {
        let parsed = self.parsed_for_source(source);
        abbr_operand(&self.dynamic_provider_target(&parsed))
            .is_some_and(|operand| !matches!(operand, AbbrOperand::Free))
    }

    pub(super) fn complete_abbr(
        &self,
        input: &str,
        cursor: usize,
        target: &ParsedCommandLine,
        cwd: &Path,
        max_results: usize,
    ) -> Option<CompletionResult> {
        let candidates = self.abbr_candidates(target, cwd)?;
        Some(if candidates.is_empty() {
            CompletionResult::suppressed()
        } else {
            CompletionResult {
                disposition: CompletionDisposition::Allowed,
                candidates: self.deduplicate_and_sort(candidates, max_results, None, None),
                framework: super::super::default_completion_framework(),
                replacement_range: token_range_at_cursor(input, cursor),
                path_component: None,
            }
        })
    }

    pub(super) fn abbr_candidates(
        &self,
        target: &ParsedCommandLine,
        cwd: &Path,
    ) -> Option<Vec<EnhancedCandidate>> {
        let operand = abbr_operand(target)?;
        let mut candidates = match operand {
            AbbrOperand::Options { scope_only, .. } => self
                .collect_static_name_candidates(target)
                .into_iter()
                .filter(|candidate| (candidate.text == "--command") == scope_only)
                .collect(),
            AbbrOperand::Free => return None,
            _ => Vec::new(),
        };
        if matches!(
            operand,
            AbbrOperand::Name(_)
                | AbbrOperand::Options {
                    global_names: true,
                    ..
                }
        ) {
            candidates.extend(self.dynamic.collect_declared_dynamic_candidates(
                "shell.abbr",
                None,
                target,
                cwd,
                CachePolicy::CachedOnly,
                None,
            ));
        }
        Some(candidates)
    }
}
