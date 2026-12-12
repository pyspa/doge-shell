//! Argument completion dispatch and wrapper-aware recursion.
//! It selects file, choice, environment, system-command, and specialized
//! generators while runtime shell state remains explicitly injected.

use crate::completion::command::{
    Argument, ArgumentType, CommandCompletionDatabase, CompletionCandidate, SubCommand,
};
use crate::completion::context::ContextCorrector;
use crate::completion::dynamic::CompletionRuntime;
use crate::completion::errors::GeneratorError;
use crate::completion::fuzzy_match_score;
use crate::completion::parser::{CompletionContext, ParsedCommandLine};
use std::sync::Arc;

use super::filesystem::{FileSystemContext, FileSystemGenerator};
use super::group::GroupGenerator;
use super::interface::InterfaceGenerator;
use super::option::OptionGenerator;
use super::process::ProcessGenerator;
use super::script::ScriptGenerator;
use super::signal::SignalGenerator;
use super::system::{
    SystemCommandCacheTicket, SystemCommandGenerator, activate_system_command_cache,
};
use super::user::UserGenerator;

use anyhow::Result;

pub struct ArgumentGenerator<'a> {
    database: &'a CommandCompletionDatabase,
    environment_names: &'a [String],
    system_command_ticket: Option<SystemCommandCacheTicket>,
    filesystem: Option<&'a FileSystemContext>,
    refresh_runtime: Option<Arc<CompletionRuntime>>,
}

impl<'a> ArgumentGenerator<'a> {
    pub(crate) fn with_background_refresh(
        mut self,
        runtime: Option<Arc<CompletionRuntime>>,
    ) -> Self {
        self.refresh_runtime = runtime;
        self
    }

    pub fn new(database: &'a CommandCompletionDatabase) -> Self {
        Self {
            database,
            environment_names: &[],
            system_command_ticket: None,
            refresh_runtime: None,
            filesystem: None,
        }
    }

    pub fn with_runtime_environment(
        database: &'a CommandCompletionDatabase,
        environment_names: &'a [String],
        system_paths: &'a [String],
    ) -> Self {
        Self::with_runtime_environment_ticket(
            database,
            environment_names,
            Some(activate_system_command_cache(system_paths)),
        )
    }

    pub(crate) fn with_runtime_environment_ticket(
        database: &'a CommandCompletionDatabase,
        environment_names: &'a [String],
        system_command_ticket: Option<SystemCommandCacheTicket>,
    ) -> Self {
        Self {
            database,
            environment_names,
            system_command_ticket,
            refresh_runtime: None,
            filesystem: None,
        }
    }

    pub(crate) fn with_filesystem_context(
        mut self,
        context: Option<&'a FileSystemContext>,
    ) -> Self {
        self.filesystem = context;
        self
    }

    /// Generate argument completion candidates
    pub fn generate_argument_candidates<F>(
        &self,
        parsed: &ParsedCommandLine,
        arg_type: Option<&ArgumentType>,
        recurse_cb: F,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError>
    where
        F: Fn(&ParsedCommandLine) -> Result<Vec<CompletionCandidate>, GeneratorError>,
    {
        let mut candidates = Vec::new();

        // Get actual argument type
        let actual_arg_type = arg_type;
        let mut resolved_arg_type = actual_arg_type.cloned();

        if let Some(arg_type) = actual_arg_type {
            candidates.extend(self.generate_candidates_for_type(arg_type, parsed)?);
        } else {
            // Try to resolve argument type from database if not specified in context
            if let Some(command_completion) = self.database.get_command(&parsed.command)
                && let CompletionContext::Argument { arg_index, .. } = parsed.completion_context
            {
                let mut current_arguments = &command_completion.arguments;
                let mut current_subcommands = &command_completion.subcommands;

                for sub_name in &parsed.subcommand_path {
                    if let Some(sub) = Self::find_matching_subcommand(current_subcommands, sub_name)
                    {
                        current_arguments = &sub.arguments;
                        current_subcommands = &sub.subcommands;
                    } else {
                        break;
                    }
                }

                if let Some(arg_def) =
                    Self::resolve_argument_definition(current_arguments, arg_index)
                    && let Some(ref arg_type) = arg_def.arg_type
                {
                    resolved_arg_type = Some(arg_type.clone());
                    candidates.extend(self.generate_candidates_for_type(arg_type, parsed)?);
                }
            }

            // Default to file completion if no candidates generated yet
            if candidates.is_empty() && resolved_arg_type.is_none() {
                candidates.extend(
                    FileSystemGenerator::file_candidates(
                        &parsed.current_token,
                        None,
                        self.filesystem,
                    )
                    .map_err(GeneratorError::Other)?,
                );
            }
        }

        let corrector = ContextCorrector::new(self.database);
        if let Some((cmd_arg_index, cmd_name)) = corrector.find_command_with_args_arg(parsed)
            && let CompletionContext::Argument { arg_index, .. } = parsed.completion_context
            && arg_index > cmd_arg_index
        {
            // Recursive completion for the inner command
            let inner_parsed = corrector.reparse_inner_command(parsed, cmd_arg_index, cmd_name);
            return recurse_cb(&inner_parsed);
        }

        Ok(candidates)
    }

    /// Generate option value completion candidates
    pub fn generate_option_value_candidates(
        &self,
        parsed: &ParsedCommandLine,
        value_type: Option<&ArgumentType>,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError> {
        let mut candidates = Vec::new();

        // Get actual value type
        let mut actual_value_type = value_type;

        // If type is not provided by context, look it up in the database
        if actual_value_type.is_none()
            && let Some(command_completion) = self.database.get_command(&parsed.command)
            && let CompletionContext::OptionValue {
                ref option_name, ..
            } = parsed.completion_context
        {
            let options = command_completion.options_for_path(&parsed.subcommand_path);
            if let Some(opt) = options.iter().find(|o| o.matches_name(option_name))
                && let Some(arg_type) = opt.value_type()
            {
                actual_value_type = Some(arg_type);
            }
        }

        if let Some(arg_type) = actual_value_type {
            candidates.extend(self.generate_candidates_for_type(arg_type, parsed)?);
        }

        // Fallback: file completion
        if candidates.is_empty() && actual_value_type.is_none() {
            candidates.extend(
                FileSystemGenerator::file_candidates(&parsed.current_token, None, self.filesystem)
                    .map_err(GeneratorError::Other)?,
            );
        }

        Ok(candidates)
    }

    /// Generate short option completion candidates
    pub fn generate_short_option_candidates<F>(
        &self,
        parsed: &ParsedCommandLine,
        recurse_cb: F,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError>
    where
        F: Fn(&ParsedCommandLine) -> Result<Vec<CompletionCandidate>, GeneratorError>,
    {
        let corrector = ContextCorrector::new(self.database);
        if let Some((cmd_index, cmd_name)) = corrector.find_command_with_args_arg(parsed) {
            let inner_parsed = corrector.reparse_inner_command(parsed, cmd_index, cmd_name);
            let mut candidates =
                if let Some(command_completion) = self.database.get_command(&parsed.command) {
                    OptionGenerator::generate_short_option_candidates(command_completion, parsed)
                        .map_err(GeneratorError::Other)?
                } else {
                    Vec::new()
                };

            candidates.extend(recurse_cb(&inner_parsed)?);
            return Ok(candidates);
        }

        if let Some(command_completion) = self.database.get_command(&parsed.command) {
            OptionGenerator::generate_short_option_candidates(command_completion, parsed)
                .map_err(GeneratorError::Other)
        } else {
            Err(GeneratorError::MissingCommand(parsed.command.clone()))
        }
    }

    /// Generate long option completion candidates
    pub fn generate_long_option_candidates<F>(
        &self,
        parsed: &ParsedCommandLine,
        recurse_cb: F,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError>
    where
        F: Fn(&ParsedCommandLine) -> Result<Vec<CompletionCandidate>, GeneratorError>,
    {
        let corrector = ContextCorrector::new(self.database);
        if let Some((cmd_index, cmd_name)) = corrector.find_command_with_args_arg(parsed) {
            let inner_parsed = corrector.reparse_inner_command(parsed, cmd_index, cmd_name);
            let mut candidates =
                if let Some(command_completion) = self.database.get_command(&parsed.command) {
                    OptionGenerator::generate_long_option_candidates(command_completion, parsed)
                        .map_err(GeneratorError::Other)?
                } else {
                    Vec::new()
                };

            candidates.extend(recurse_cb(&inner_parsed)?);
            return Ok(candidates);
        }

        if let Some(command_completion) = self.database.get_command(&parsed.command) {
            OptionGenerator::generate_long_option_candidates(command_completion, parsed)
                .map_err(GeneratorError::Other)
        } else {
            Err(GeneratorError::MissingCommand(parsed.command.clone()))
        }
    }

    fn generate_system_command_candidates(
        &self,
        current_token: &str,
    ) -> Result<Vec<CompletionCandidate>> {
        Ok(self
            .system_command_ticket
            .as_ref()
            .map(|ticket| {
                SystemCommandGenerator::from_activation(ticket.clone())
                    .generate_for_runtime(current_token, self.refresh_runtime.as_ref())
            })
            .transpose()?
            .unwrap_or_default())
    }

    fn generate_executable_candidates(
        &self,
        parsed: &ParsedCommandLine,
    ) -> Result<Vec<CompletionCandidate>> {
        let query = parsed.completion_query();
        let Some(filesystem) = self.filesystem.filter(|_| query.contains('/')) else {
            return self.generate_system_command_candidates(&query);
        };
        let raw = &parsed.current_token;
        let mut candidates = FileSystemGenerator::file_candidates(raw, None, Some(filesystem))?;
        candidates.retain(|candidate| {
            matches!(
                candidate.completion_type,
                crate::completion::command::CompletionType::Directory
                    | crate::completion::command::CompletionType::HomeDirectory
            ) || crate::environment::is_executable_file(
                &filesystem.lookup_directory(&candidate.text, raw.starts_with("~/")),
            )
        });
        // The filesystem generator renders "." paths as bare names. In an
        // executable slot "./" explicitly bypasses PATH, so keep that spelling.
        if query.starts_with("./") {
            for candidate in &mut candidates {
                if !candidate.text.starts_with("./") {
                    candidate.text.insert_str(0, "./");
                }
            }
        }
        Ok(candidates)
    }

    /// Generate completion candidates based on type
    pub fn generate_candidates_for_type(
        &self,
        arg_type: &ArgumentType,
        parsed: &ParsedCommandLine,
    ) -> Result<Vec<CompletionCandidate>> {
        let query = parsed.completion_query();
        match arg_type {
            ArgumentType::File { extensions } => FileSystemGenerator::file_candidates(
                &parsed.current_token,
                extensions.as_ref(),
                self.filesystem,
            ),
            ArgumentType::Directory => {
                FileSystemGenerator::directory_candidates(&parsed.current_token, self.filesystem)
            }
            ArgumentType::Choice(choices) => {
                let has_prefix = choices.iter().any(|choice| choice.starts_with(&query));
                Ok(choices
                    .iter()
                    .filter(|choice| {
                        if has_prefix {
                            choice.starts_with(&query)
                        } else {
                            fuzzy_match_score(choice, &query).is_some()
                        }
                    })
                    .map(|choice| CompletionCandidate::argument(choice.clone(), None))
                    .collect())
            }
            ArgumentType::Command | ArgumentType::CommandWithArgs => {
                self.generate_executable_candidates(parsed)
            }
            ArgumentType::Environment => {
                let mut candidates = Vec::with_capacity(32);
                for key in self.environment_names {
                    if fuzzy_match_score(key, &query).is_some() {
                        candidates.push(CompletionCandidate::argument(key.clone(), None));
                    }
                }
                Ok(candidates)
            }
            ArgumentType::Script(command) => {
                ScriptGenerator::default().generate_script_candidates(command, parsed)
            }
            ArgumentType::Dynamic { .. } => Ok(Vec::new()),
            ArgumentType::Process => ProcessGenerator::new().generate_candidates(&query),
            ArgumentType::User => UserGenerator::new().generate_candidates(&query),
            ArgumentType::Group => GroupGenerator::new().generate_candidates(&query),
            ArgumentType::Signal => SignalGenerator::new().generate_candidates(&query),
            ArgumentType::Interface => InterfaceGenerator::new().generate_candidates(&query),
            _ => Ok(Vec::new()),
        }
    }

    fn resolve_argument_definition(arguments: &[Argument], arg_index: usize) -> Option<&Argument> {
        arguments.get(arg_index).or_else(|| {
            arguments
                .last()
                .filter(|argument| argument.multiple && !arguments.is_empty())
        })
    }

    fn find_matching_subcommand<'b>(
        subcommands: &'b [SubCommand],
        name: &str,
    ) -> Option<&'b SubCommand> {
        subcommands.iter().find(|subcommand| {
            subcommand.name == name || subcommand.aliases.iter().any(|alias| alias == name)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::command::{Argument, CommandCompletion, CompletionType};
    use tempfile::tempdir;

    fn parsed_argument(command: &str, current_token: String) -> ParsedCommandLine {
        ParsedCommandLine {
            command: command.to_string(),
            subcommand_path: vec![],
            raw_args: vec![current_token.clone()],
            args: vec![current_token.clone()],
            options: vec![],
            current_token: current_token.clone(),
            current_arg: Some(current_token),
            completion_context: CompletionContext::Argument {
                arg_index: 0,
                arg_type: None,
            },
            specified_options: vec![],
            specified_arguments: vec![],
            cursor_index: 0,
            source: None,
        }
    }

    fn db_with_argument_type(arg_type: Option<ArgumentType>) -> CommandCompletionDatabase {
        let mut db = CommandCompletionDatabase::new();
        db.add_command(CommandCompletion {
            short_option_clusters: None,
            command: "cmd".to_string(),
            description: None,
            global_options: vec![],
            subcommands: vec![],
            arguments: vec![Argument {
                name: "value".to_string(),
                description: None,
                multiple: false,
                stop_after: false,
                arg_type,
            }],
        });
        db
    }

    #[test]
    fn explicit_scalar_argument_types_do_not_fallback_to_files() {
        let temp = tempdir().unwrap();
        std::fs::write(temp.path().join("alpha.txt"), "").unwrap();
        let token = temp.path().join("alp").to_string_lossy().to_string();

        for arg_type in [
            ArgumentType::String,
            ArgumentType::Number,
            ArgumentType::Url,
            ArgumentType::Regex,
        ] {
            let db = db_with_argument_type(Some(arg_type));
            let parsed = parsed_argument("cmd", token.clone());
            let candidates = ArgumentGenerator::new(&db)
                .generate_argument_candidates(&parsed, None, |_| Ok(Vec::new()))
                .unwrap();

            assert!(
                candidates.is_empty(),
                "explicit scalar type should not fallback to file candidates: {candidates:?}"
            );
        }
    }

    #[test]
    fn untyped_argument_still_fallbacks_to_files() {
        let temp = tempdir().unwrap();
        let file = temp.path().join("alpha.txt");
        std::fs::write(&file, "").unwrap();
        let token = temp.path().join("alp").to_string_lossy().to_string();

        let db = db_with_argument_type(None);
        let parsed = parsed_argument("cmd", token);
        let candidates = ArgumentGenerator::new(&db)
            .generate_argument_candidates(&parsed, None, |_| Ok(Vec::new()))
            .unwrap();

        assert!(
            candidates.iter().any(|candidate| {
                candidate.completion_type == CompletionType::File
                    && candidate.text == file.to_string_lossy()
            }),
            "untyped argument should keep file fallback: {candidates:?}"
        );
    }
}
