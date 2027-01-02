use crate::completion::command::{
    ArgumentType, CommandCompletion, CompletionCandidate, SubCommand,
};
use crate::completion::fuzzy::fuzzy_rank;
use crate::completion::parser::{CompletionContext, ParsedCommandLine};
use anyhow::Result;

pub struct SubCommandGenerator;

impl SubCommandGenerator {
    pub fn generate_candidates(
        command_completion: &CommandCompletion,
        parsed: &ParsedCommandLine,
        // We need a callback or helper for arguments
        arg_generator_fn: impl Fn(&ArgumentType, &ParsedCommandLine) -> Result<Vec<CompletionCandidate>>,
    ) -> Result<Vec<CompletionCandidate>> {
        let mut candidates = Vec::with_capacity(16);
        let current_subcommand = command_completion
            .subcommands_on_path(&parsed.subcommand_path)
            .last();

        if let Some(subcommand) = current_subcommand {
            // Nested subcommand candidates
            candidates.extend(Self::match_subcommands(
                &subcommand.subcommands,
                &parsed.completion_query(),
            ));
        } else {
            // Match subcommands
            candidates.extend(Self::match_subcommands(
                &command_completion.subcommands,
                &parsed.completion_query(),
            ));

            // Check if we should suggest arguments
            let arg_index = parsed.specified_arguments.len();
            if arg_index < command_completion.arguments.len() {
                let arg_def = &command_completion.arguments[arg_index];
                let arg_candidates = arg_generator_fn(
                    arg_def.arg_type.as_ref().unwrap_or(&ArgumentType::String),
                    parsed,
                )?;
                candidates.extend(arg_candidates);
            }
        }

        if candidates.is_empty() {
            // Fallback for unknown commands OR valid commands with undefined arguments
            // This ensures `git add <file>` works even if we have some minimal git definition
            candidates.extend(arg_generator_fn(
                &ArgumentType::File { extensions: None },
                parsed,
            )?);
        }

        Ok(candidates)
    }

    pub(super) fn argument_fallback(
        definition: &CommandCompletion,
        parsed: &ParsedCommandLine,
    ) -> Vec<CompletionCandidate> {
        Self::argument_slot(definition, parsed).map_or_else(Vec::new, |(children, query)| {
            Self::match_subcommands(children, &query)
        })
    }

    /// Avoid allocating a list of descriptions for each ghost-text probe.
    pub(crate) fn has_argument_fallback(
        definition: &CommandCompletion,
        parsed: &ParsedCommandLine,
    ) -> bool {
        Self::argument_slot(definition, parsed).is_some_and(|(children, query)| {
            children
                .iter()
                .flat_map(Self::names)
                .any(|name| crate::completion::fuzzy_match_score(name, &query).is_some())
        })
    }

    fn names(sc: &SubCommand) -> impl Iterator<Item = &String> {
        std::iter::once(&sc.name).chain(&sc.aliases)
    }

    /// A non-prefix word is parsed as an argument. Recover subcommands only
    /// in an untyped first slot. Git aliases share this slot and are collected
    /// separately by the dynamic provider.
    fn argument_slot<'a>(
        definition: &'a CommandCompletion,
        parsed: &ParsedCommandLine,
    ) -> Option<(&'a [SubCommand], String)> {
        if !matches!(
            parsed.completion_context,
            CompletionContext::Argument {
                arg_index: 0,
                arg_type: None
            }
        ) {
            return None;
        }
        let (arguments, children) = definition
            .subcommands_on_path(&parsed.subcommand_path)
            .last()
            .map_or((&definition.arguments, &definition.subcommands), |sub| {
                (&sub.arguments, &sub.subcommands)
            });
        if children.is_empty() || arguments.first().is_some_and(|arg| {
            !matches!(&arg.arg_type, Some(ArgumentType::Dynamic { provider, .. }) if provider == "git.alias")
        }) {
            return None;
        }
        let query = parsed.completion_query();
        if query.is_empty()
            || query.starts_with(['-', '.', '~'])
            || query.contains('/')
            || parsed.source.as_ref().is_some_and(|source| {
                crate::completion::context::scan_scoped_options(definition, source)
                    .terminator
                    .is_some_and(|index| index < source.cursor_word)
            })
        {
            return None;
        }
        Some((children, query))
    }

    /// Match subcommands with **prefix-first, fuzzy-fallback** semantics: when
    /// any subcommand prefix-matches the token we return only those (so `git a`
    /// stays scoped to add/am/apply/…); only when nothing prefix-matches do we
    /// fall back to fuzzy matching (so `git ct` can still reach `commit`).
    fn match_subcommands(
        subcommands: &[SubCommand],
        current_token: &str,
    ) -> Vec<CompletionCandidate> {
        let prefix: Vec<_> = subcommands
            .iter()
            .filter_map(|sc| {
                Self::names(sc)
                    .find(|name| name.starts_with(current_token))
                    .map(|name| {
                        CompletionCandidate::subcommand(name.clone(), sc.description.clone())
                    })
            })
            .collect();
        if !prefix.is_empty() {
            return prefix;
        }
        subcommands
            .iter()
            .filter_map(|sc| {
                let (score, name) = Self::names(sc)
                    .filter_map(|name| fuzzy_rank(name, current_token).map(|score| (score, name)))
                    .max_by_key(|(score, _)| *score)?;
                let mut candidate =
                    CompletionCandidate::subcommand(name.clone(), sc.description.clone());
                candidate.priority = candidate.priority.saturating_add_signed(score as i32);
                Some(candidate)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(name: &str) -> SubCommand {
        SubCommand {
            name: name.to_string(),
            description: None,
            aliases: vec![],
            options: vec![],
            arguments: vec![],
            subcommands: vec![],
        }
    }

    fn texts(subs: &[SubCommand], token: &str) -> Vec<String> {
        SubCommandGenerator::match_subcommands(subs, token)
            .into_iter()
            .map(|c| c.text)
            .collect()
    }

    #[test]
    fn prefix_matches_win_and_exclude_fuzzy_noise() {
        let subs = vec![sub("add"), sub("am"), sub("commit"), sub("branch")];
        let got = texts(&subs, "a");
        // Only prefix `a*` — not `branch`/`commit` (which merely contain 'a').
        assert!(got.contains(&"add".to_string()));
        assert!(got.contains(&"am".to_string()));
        assert!(!got.contains(&"branch".to_string()), "got: {got:?}");
        assert!(!got.contains(&"commit".to_string()), "got: {got:?}");
    }

    #[test]
    fn fuzzy_fallback_when_no_prefix_match() {
        let subs = vec![sub("add"), sub("commit"), sub("checkout")];
        let got = texts(&subs, "ct");
        // Nothing starts with "ct" → fuzzy fallback reaches `commit`.
        assert!(got.contains(&"commit".to_string()), "got: {got:?}");
    }

    #[test]
    fn empty_token_returns_all_via_prefix() {
        let subs = vec![sub("add"), sub("commit")];
        assert_eq!(texts(&subs, "").len(), 2);
    }
}
