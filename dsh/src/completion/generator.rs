use super::command::{CommandCompletionDatabase, CompletionCandidate};
use super::context::ContextCorrector;
pub use super::errors::GeneratorError;
use super::generators::argument::ArgumentGenerator;
use super::generators::command::CommandGenerator;
use super::generators::filesystem::{FileSystemContext, FileSystemGenerator};
use super::parser::{CompletionContext, ParsedCommandLine};
use crate::completion::dynamic::CompletionRuntime;
use anyhow::Result;
use std::sync::Arc;

#[cfg(test)]
pub(crate) use super::generators::system::publish_system_command_scan;
pub(crate) use super::generators::system::{
    SystemCommandCacheTicket, SystemCommandScanTicket, activate_system_command_cache,
    begin_background_system_command_scan, publish_cached_system_commands,
    publish_system_command_scan_if, release_system_command_scan, system_command_scan_is_current,
};

/// Completion candidate generator.
///
/// Runtime shell state is injected explicitly via
/// `with_runtime_environment`; pure parser/unit tests use `new` with empty
/// names and paths. Never falls back to `std::env`: the shell `Environment` is
/// authoritative.
pub struct CompletionGenerator<'a> {
    /// Command completion database
    database: &'a CommandCompletionDatabase,
    environment_names: &'a [String],
    system_command_ticket: Option<SystemCommandCacheTicket>,
    filesystem: Option<&'a FileSystemContext>,
    refresh_runtime: Option<Arc<CompletionRuntime>>,
}

impl<'a> CompletionGenerator<'a> {
    /// Use the existing completion runtime to notify interactive PATH refreshes.
    pub(crate) fn with_background_refresh(
        mut self,
        runtime: Option<Arc<CompletionRuntime>>,
    ) -> Self {
        self.refresh_runtime = runtime;
        self
    }

    /// Create a generator for pure parsing/tests without runtime shell state.
    pub fn new(database: &'a CommandCompletionDatabase) -> Self {
        Self {
            database,
            environment_names: &[],
            system_command_ticket: None,
            refresh_runtime: None,
            filesystem: None,
        }
    }

    /// Create a generator with one consistent runtime shell-state snapshot.
    pub fn with_runtime_environment(
        database: &'a CommandCompletionDatabase,
        environment_names: &'a [String],
        system_paths: &'a [String],
    ) -> Self {
        Self::with_runtime_environment_ticket(
            database,
            environment_names,
            activate_system_command_cache(system_paths),
        )
    }

    pub(crate) fn with_runtime_environment_ticket(
        database: &'a CommandCompletionDatabase,
        environment_names: &'a [String],
        system_command_ticket: SystemCommandCacheTicket,
    ) -> Self {
        Self {
            database,
            environment_names,
            system_command_ticket: Some(system_command_ticket),
            refresh_runtime: None,
            filesystem: None,
        }
    }

    pub(crate) fn with_filesystem_context(mut self, context: &'a FileSystemContext) -> Self {
        self.filesystem = Some(context);
        self
    }

    /// Get available command list (for debugging)
    pub fn get_available_commands(&self) -> Vec<String> {
        self.database
            .get_command_names()
            .into_iter()
            .cloned()
            .collect()
    }

    /// Check if a command has JSON completion data available
    pub fn has_command_completion(&self, command: &str) -> bool {
        self.database.get_command(command).is_some()
    }

    /// Public fallback generator (Files + System)
    pub fn generate_fallback_candidates(
        &self,
        current_token: &str,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError> {
        let mut candidates =
            FileSystemGenerator::file_candidates(current_token, None, self.filesystem)
                .map_err(GeneratorError::Other)?;

        if let Some(ticket) = &self.system_command_ticket {
            candidates.extend(
                crate::completion::generators::system::SystemCommandGenerator::from_activation(
                    ticket.clone(),
                )
                .generate_for_runtime(current_token, self.refresh_runtime.as_ref())
                .map_err(|e| GeneratorError::Other(anyhow::anyhow!(e)))?,
            );
        }

        Ok(candidates)
    }

    /// Generate completion candidates from parsed command line
    ///
    /// This method also corrects the parsed command line if the parser
    /// incorrectly identified arguments as subcommands.
    pub fn correct_parsed_command_line(&self, parsed: &ParsedCommandLine) -> ParsedCommandLine {
        ContextCorrector::new(self.database).correct_parsed_command_line(parsed)
    }

    /// Generate completion candidates from parsed command line
    pub fn generate_candidates(
        &self,
        parsed: &ParsedCommandLine,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError> {
        self.generate_candidates_impl(parsed)
    }

    fn generate_candidates_impl(
        &self,
        parsed: &ParsedCommandLine,
    ) -> Result<Vec<CompletionCandidate>, GeneratorError> {
        let corrected = self.correct_parsed_command_line(parsed);

        match &corrected.completion_context {
            CompletionContext::Command => self
                .command_generator()
                .generate_command_candidates(&corrected.completion_query()),
            CompletionContext::SubCommand => self
                .command_generator()
                .generate_subcommand_candidates(&corrected, |arg_type, p| {
                    self.argument_generator()
                        .generate_candidates_for_type(arg_type, p)
                }),
            CompletionContext::ShortOption => self
                .argument_generator()
                .generate_short_option_candidates(&corrected, |p| self.generate_candidates(p)),
            CompletionContext::LongOption => self
                .argument_generator()
                .generate_long_option_candidates(&corrected, |p| self.generate_candidates(p)),
            CompletionContext::OptionValue {
                option_name: _,
                value_type,
            } => self
                .argument_generator()
                .generate_option_value_candidates(&corrected, value_type.as_ref()),
            CompletionContext::Argument {
                arg_index: _,
                arg_type,
            } => self.argument_generator().generate_argument_candidates(
                &corrected,
                arg_type.as_ref(),
                |p| self.generate_candidates(p),
            ),
            CompletionContext::Exhausted | CompletionContext::Unknown => Ok(Vec::new()),
        }
    }

    fn command_generator(&self) -> CommandGenerator<'_> {
        CommandGenerator::with_runtime_environment_ticket(
            self.database,
            self.environment_names,
            self.system_command_ticket.clone(),
        )
        .with_background_refresh(self.refresh_runtime.clone())
    }

    fn argument_generator(&self) -> ArgumentGenerator<'_> {
        ArgumentGenerator::with_runtime_environment_ticket(
            self.database,
            self.environment_names,
            self.system_command_ticket.clone(),
        )
        .with_background_refresh(self.refresh_runtime.clone())
        .with_filesystem_context(self.filesystem)
    }
}

#[cfg(test)]
mod tests;
