//! `IntegratedCompletionEngine`: the orchestrator that turns a parsed command
//! line into ranked `EnhancedCandidate`s, merging the JSON-declared command
//! database, the command-name-keyed dynamic providers (`providers.rs`), ghost
//! text, history-frequency boosts (`scoring.rs`), and shell state
//! (variables, jobs, aliases). The engine's own struct, cache, and `complete`
//! entry point stay in this file; supporting types and free functions live
//! in the sibling modules below.
use super::cache::CompletionCache;
use super::command::{ArgumentType, CommandCompletionDatabase, CommandOption, CompletionCandidate};
use super::context::ContextCorrector;
use super::dynamic::{CachePolicy, CompletionRuntime, DynamicCompletionProvider};

use super::framework::CompletionFrameworkKind;

use super::generator::CompletionGenerator;
use crate::completion::generators::filesystem::{FileSystemContext, FileSystemGenerator};

use super::json_loader::JsonCompletionLoader;
use super::parser::{self, CommandLineParser, ParsedCommandLine};
use crate::completion::display::Candidate;
use crate::completion::generators::argument::ArgumentGenerator;
use crate::environment::Environment;
use anyhow::Result;
use dsh_builtin::project;
use parking_lot::{Mutex, RwLock};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{debug, warn};

mod aliases;
mod candidate;
mod command_candidates;
mod dynamic_dispatch;
mod finalize;
mod fragments;
mod generic;
pub(crate) use generic::GenericCompletion;
mod ghost;
mod git_directory;
mod nested;
mod path_component;
mod predicates;
mod providers;
mod range;
mod reference;
pub(crate) use reference::{ParameterWord, parameter_word_at_cursor};
mod scoring;
mod sources;
mod timing;

pub use candidate::{CandidateType, EnhancedCandidate};
pub(crate) use predicates::matches_prefix;
use predicates::*;
use providers::*;
pub use range::CompletionReplacementRange;
use range::*;
pub(crate) use range::{CompletionInput, editable_token_range_at_cursor};
use scoring::*;
use timing::*;

const DEFAULT_CACHE_TTL_MS: u64 = 3000;
const HISTORY_BOOST_SCAN_LIMIT: usize = 512;
/// How long "this command has no JSON completion definition" is trusted. Long
/// enough that typing never re-stats the same name, short enough that a
/// definition written mid-session (`comp-gen`) starts working without a restart.
const MISSING_COMPLETION_TTL: Duration = Duration::from_secs(30);
/// How many `CommandWithArgs` wrappers (`sudo env pacman ...`) are peeled off
/// before giving up. Deeper nesting is not realistic at a prompt.
const MAX_COMMAND_WRAPPER_DEPTH: usize = 3;
const HISTORY_BOOST_SCORE_CAP: u32 = 5000;
const JS_TASK_SOURCES: &[&str] = &["npm", "pnpm", "yarn", "bun"];
const DENO_TASK_SOURCES: &[&str] = &["deno"];
const JUST_TASK_SOURCES: &[&str] = &["just"];
const MAKE_TASK_SOURCES: &[&str] = &["make"];

#[derive(Debug, Clone, Copy)]
struct CompletionRequest<'a> {
    input: &'a str,
    current_dir: &'a Path,
    git_target: Option<&'a super::dynamic::GitTarget>,
    max_results: usize,
    cursor_pos: usize,
}

impl<'a> CompletionRequest<'a> {
    fn new(input: &'a str, current_dir: &'a Path, max_results: usize, cursor_pos: usize) -> Self {
        Self {
            input,
            current_dir,
            git_target: None,
            max_results,
            cursor_pos,
        }
    }
}

#[derive(Debug, Default)]
struct CandidateBatch {
    candidates: Vec<EnhancedCandidate>,
    exclusive: bool,
    framework: Option<CompletionFrameworkKind>,
}

impl CandidateBatch {
    fn empty() -> Self {
        Self {
            candidates: Vec::new(),
            exclusive: false,
            framework: None,
        }
    }

    fn inclusive_with_framework(
        candidates: Vec<EnhancedCandidate>,
        framework: CompletionFrameworkKind,
    ) -> Self {
        Self {
            candidates,
            exclusive: false,
            framework: Some(framework),
        }
    }

    fn exclusive_with_framework(
        candidates: Vec<EnhancedCandidate>,
        framework: CompletionFrameworkKind,
    ) -> Self {
        Self {
            candidates,
            exclusive: true,
            framework: Some(framework),
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedCommandLineCache {
    input: String,
    cursor_pos: usize,
    alias_generation: u64,
    parsed: Arc<ParsedCommandLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionDisposition {
    Allowed,
    Suppressed,
    /// A cold dynamic lookup is still being collected; do not use file fallback.
    Pending,
}

#[derive(Debug)]
pub struct CompletionResult {
    pub disposition: CompletionDisposition,
    pub candidates: Vec<EnhancedCandidate>,
    pub framework: CompletionFrameworkKind,
    pub replacement_range: Option<CompletionReplacementRange>,
    pub(crate) path_component: Option<path_component::PathComponent>,
}

impl CompletionResult {
    fn suppressed() -> Self {
        Self {
            disposition: CompletionDisposition::Suppressed,
            candidates: Vec::new(),
            framework: super::default_completion_framework(),
            replacement_range: None,
            path_component: None,
        }
    }
}

struct CandidateAggregator<'a> {
    engine: &'a IntegratedCompletionEngine,
    max_results: usize,
    collected: Vec<EnhancedCandidate>,
    framework: Option<CompletionFrameworkKind>,
    command_context: Option<String>,
}

impl<'a> CandidateAggregator<'a> {
    fn new(
        engine: &'a IntegratedCompletionEngine,
        max_results: usize,
        command_context: Option<String>,
    ) -> Self {
        Self {
            engine,
            max_results,
            collected: Vec::new(),
            framework: None,
            command_context,
        }
    }

    fn extend(&mut self, batch: CandidateBatch) -> bool {
        if batch.candidates.is_empty() {
            return !batch.exclusive;
        }

        debug!(
            "Aggregating {} candidates (exclusive: {})",
            batch.candidates.len(),
            batch.exclusive
        );
        self.collected.extend(batch.candidates);
        if self.framework.is_none() {
            self.framework = batch.framework;
        }
        !batch.exclusive
    }

    fn finalize(
        self,
        history: Option<&Arc<parking_lot::Mutex<crate::history::History>>>,
    ) -> CompletionResult {
        let candidates = self.engine.deduplicate_and_sort(
            self.collected,
            self.max_results,
            history,
            self.command_context.as_deref(),
        );

        // Determine framework based on candidate types:
        // - If all candidates are File or Directory, use Inline
        // - Otherwise, use the batch framework or default
        let all_file_or_dir =
            !candidates.is_empty() && candidates.iter().all(|c| c.candidate_type.is_path());

        let framework = if all_file_or_dir {
            CompletionFrameworkKind::Inline
        } else {
            self.framework
                .unwrap_or_else(super::default_completion_framework)
        };

        CompletionResult {
            disposition: CompletionDisposition::Allowed,
            candidates,
            framework,
            replacement_range: None,
            path_component: None,
        }
    }
}

/// Integrated completion engine - integrates all completion features
pub struct IntegratedCompletionEngine {
    /// JSON-based command completion
    command_completion: Arc<Mutex<CommandCompletionDatabase>>,
    loader: Option<JsonCompletionLoader>,
    /// Commands recently found to have no JSON definition, so the loader is not
    /// re-run for them on every keystroke. TTL-bounded so a definition created
    /// mid-session (e.g. by `comp-gen`) is still picked up.
    missing_command_completions: RwLock<HashMap<String, Instant>>,
    /// Command line parser
    parser: CommandLineParser,
    parsed_cache: RwLock<Option<ParsedCommandLineCache>>,

    /// Dynamic completion registry

    /// Short lived completion cache, scoped by PATH generation, aliases, cwd and HOME.
    cache: CompletionCache<EnhancedCandidate>,
    framework_cache: RwLock<HashMap<(u64, String), CompletionFrameworkKind>>,
    shell_jobs: RwLock<Vec<(usize, String, String)>>,
    chat_task_id: RwLock<Option<String>>,
    dynamic: DynamicCompletionProvider,
    runtime: Arc<CompletionRuntime>,

    /// Shell environment (for dynamic completion)
    pub environment: Arc<RwLock<Environment>>,
}

impl IntegratedCompletionEngine {
    /// Create a new integrated completion engine
    pub fn new(environment: Arc<RwLock<Environment>>) -> Self {
        let runtime = Arc::new(CompletionRuntime::new());
        Self {
            command_completion: Arc::new(Mutex::new(CommandCompletionDatabase::new())),
            loader: None,
            missing_command_completions: RwLock::new(HashMap::new()),
            parser: CommandLineParser::new(),
            parsed_cache: RwLock::new(None),

            cache: CompletionCache::new(Duration::from_millis(DEFAULT_CACHE_TTL_MS)),
            framework_cache: RwLock::new(HashMap::new()),
            shell_jobs: RwLock::new(Vec::new()),
            chat_task_id: RwLock::new(None),
            dynamic: DynamicCompletionProvider::with_runtime(environment.clone(), runtime.clone()),
            runtime,
            environment,
        }
    }

    pub(crate) fn set_notifier(&self, sender: tokio::sync::mpsc::UnboundedSender<()>) {
        self.runtime.set_notifier(sender);
    }

    pub(crate) fn runtime(&self) -> Arc<CompletionRuntime> {
        self.runtime.clone()
    }

    pub(crate) fn set_shell_jobs(&self, jobs: Vec<(usize, String, String)>) {
        let mut current = self.shell_jobs.write();
        if *current == jobs {
            return;
        }
        *current = jobs;
        self.cache.clear();
        self.framework_cache.write().clear();
    }

    pub(crate) fn set_chat_task_id(&self, task_id: Option<String>) {
        let mut current = self.chat_task_id.write();
        if *current != task_id {
            *current = task_id;
            self.cache.clear();
            self.framework_cache.write().clear();
        }
    }

    /// Initialize the command completion database
    /// This now sets up the loader but does not eagerly load everything
    pub fn initialize_command_completion(&mut self) -> Result<()> {
        let loader = JsonCompletionLoader::new();
        // We start with an empty database and load on demand
        self.loader = Some(loader);
        Ok(())
    }

    /// Share the normalized parse across history, ghost and filesystem lookups.
    fn convert_to_parsed_command_line(
        &self,
        input: &str,
        cursor_pos: usize,
    ) -> Arc<ParsedCommandLine> {
        let alias_generation = self.environment.read().variable_state.alias.generation();
        if let Some(cached) = self.parsed_cache.read().as_ref()
            && cached.input == input
            && cached.cursor_pos == cursor_pos
            && cached.alias_generation == alias_generation
        {
            return cached.parsed.clone();
        }

        let cursor_byte = super::command_segment::char_to_byte(input, cursor_pos);
        let mut parsed = self.parser.parse(input, cursor_byte);
        self.normalize_parsed_command_line(&mut parsed);

        let parsed = Arc::new(parsed);
        *self.parsed_cache.write() = Some(ParsedCommandLineCache {
            input: input.to_string(),
            cursor_pos,
            alias_generation,
            parsed: parsed.clone(),
        });

        parsed
    }

    /// Resolve the alias, load the command definition and apply context
    /// correction to a freshly parsed line.
    ///
    /// Shared by the top-level parse and by wrapper unwrapping so an inner
    /// command line (`pacman -R` inside `sudo pacman -R`) is normalized exactly
    /// like a line typed on its own.
    fn normalize_parsed_command_line(&self, parsed: &mut ParsedCommandLine) {
        if parsed
            .source
            .as_ref()
            .is_some_and(|source| source.suppressed)
        {
            return;
        }
        self.expand_completion_alias(parsed);

        self.ensure_command_completion_loaded(&parsed.command);
        {
            let db_lock = self.command_completion.lock();
            if db_lock.get_command(&parsed.command).is_some() {
                *parsed = CompletionGenerator::new(&db_lock).correct_parsed_command_line(parsed);
            }
        }

        // Update args to use specified_arguments and options to use specified_options
        parsed.args = parsed.specified_arguments.clone();
        parsed.options = parsed.specified_options.clone();
    }

    fn ensure_command_completion_loaded(&self, command_name: &str) {
        if command_name.is_empty() {
            return;
        }

        let Some(loader) = &self.loader else {
            return;
        };

        // The lock is released before the loader runs: `load_command_completion`
        // stats several directories, and every keystroke reaches this method.
        {
            let db = self.command_completion.lock();
            if db.get_command(command_name).is_some() {
                return;
            }
        }

        // Most command names typed at a prompt have no JSON definition — that
        // includes every prefix of a name as it is being typed — so without this
        // the same directory stats are repeated on every keystroke, forever.
        if let Some(checked_at) = self.missing_command_completions.read().get(command_name)
            && checked_at.elapsed() < MISSING_COMPLETION_TTL
        {
            return;
        }

        debug!("Lazy loading completion for command: {}", command_name);
        match loader.load_command_completion(command_name) {
            Ok(Some(completion)) => {
                self.missing_command_completions
                    .write()
                    .remove(command_name);
                self.command_completion.lock().add_command(completion);
            }
            Ok(None) => {
                debug!("No completion definition found for {}", command_name);
                self.remember_missing_command_completion(command_name);
            }
            Err(e) => {
                warn!("Failed to load completion for {}: {}", command_name, e);
                self.remember_missing_command_completion(command_name);
            }
        }
    }

    fn remember_missing_command_completion(&self, command_name: &str) {
        let now = Instant::now();
        let mut missing = self.missing_command_completions.write();
        missing.retain(|_, checked_at| now.duration_since(*checked_at) < MISSING_COMPLETION_TTL);
        missing.insert(command_name.to_string(), now);
    }

    /// Execute integrated completion
    pub async fn complete(
        &self,
        input: &str,
        cursor_pos: usize,
        current_dir: &Path,
        max_results: usize,
        history: Option<&Arc<parking_lot::Mutex<crate::history::History>>>,
    ) -> CompletionResult {
        debug!(
            "Integrated completion for: '{}' at position {} in {:?}",
            input, cursor_pos, current_dir
        );

        let mut timing = CompletionTiming::start();
        let input_len = input.chars().count();
        let cursor_pos = cursor_pos.min(input_len);
        use super::command_segment::{CompletionScope, char_to_byte, completion_scope};
        let cursor_byte = char_to_byte(input, cursor_pos);
        match completion_scope(input, cursor_byte) {
            CompletionScope::Outer => {}
            CompletionScope::Opaque => return CompletionResult::suppressed(),
            CompletionScope::Substitution(body) => {
                return self
                    .complete_substitution(input, cursor_byte, body, current_dir, max_results)
                    .await;
            }
        }

        let parsed_command_line = self.convert_to_parsed_command_line(input, cursor_pos);
        let Some((mut target, completion_dir)) =
            self.completion_target(&parsed_command_line, current_dir)
        else {
            return CompletionResult::suppressed();
        };
        if let Some(result) = self
            .attached_name(input, cursor_pos, &target, max_results)
            .or_else(|| self.complete_abbr(input, cursor_pos, &target, current_dir, max_results))
        {
            return result;
        }
        // Resolve variable and home names before consulting cached candidates.
        let reference_site = reference::Reference::at_cursor(&parsed_command_line, cursor_pos);
        if matches!(reference_site, reference::ReferenceSite::Protected { .. }) {
            return CompletionResult::suppressed();
        }
        if let reference::ReferenceSite::Name(reference, range) = reference_site
            && let Some(mut candidates) = reference.candidates(self)
        {
            candidates.truncate(max_results);
            timing.finish(input, "special_token");
            return CompletionResult::for_range(candidates, range);
        }

        let source_request = CompletionRequest::new(input, current_dir, max_results, cursor_pos);
        let request = completion_dir.request(input, max_results, cursor_pos);
        let mut replacement_range = completion_replacement_range(input, cursor_pos, &target);
        if fragments::prepare_features(input, cursor_pos, &mut target, &mut replacement_range)
            .is_none()
        {
            return CompletionResult::suppressed();
        }
        let dynamic_generation = self.dynamic.refresh_generation();
        // A request that starts while dynamic data is in flight stays
        // non-cacheable for its lifetime: the refresh may finish after this
        // request has already observed only part of the old/new state, so a
        // later "pending became false" is not proof that this request built a
        // stable snapshot. A later request may publish the settled result.
        let mut cache_allowed = request.git_target.is_none()
            && cursor_pos == input_len
            && !parsed_command_line
                .source
                .as_ref()
                .is_some_and(|source| source.multiple)
            && completion_cache_allowed(&parsed_command_line)
            && !is_nx_project_task_completion(self, &parsed_command_line)
            && !self.dynamic.has_async_fallback()
            && !self.dynamic.has_pending_refresh();
        timing.mark("parse");
        // File and command candidates depend on the request's directory and
        // logical shell environment, even when the input text is unchanged.
        let cache_scope = self.current_cache_scope(request.current_dir, request.max_results);

        if cache_allowed
            && !request.input.is_empty()
            && let Some(hit) = self.cache.lookup_scoped_exact(cache_scope, request.input)
        {
            timing.mark("cache_lookup");
            debug!(
                "cache hit for '{}' (key: '{}', exact: {})",
                request.input, hit.key, hit.exact
            );

            // Prefixes may cross argument/subcommand boundaries (go -> go mod).
            // Reuse only exact input snapshots; provider caches remain scoped separately.
            if hit.exact {
                // A hit must not postpone refresh indefinitely: filesystem
                // and other source data can change while TAB is repeated.
                let framework = self
                    .lookup_cached_framework(cache_scope, &hit.key)
                    .unwrap_or_else(super::default_completion_framework);

                timing.finish(request.input, "cache_hit");
                return CompletionResult {
                    disposition: CompletionDisposition::Allowed,
                    candidates: hit.candidates,
                    framework,
                    replacement_range,
                    path_component: None,
                };
            }
        } else {
            timing.mark("cache_lookup");
        }

        let command_context = if !parsed_command_line.command.is_empty() {
            Some(parsed_command_line.command.clone())
        } else {
            None
        };

        let mut aggregator =
            CandidateAggregator::new(self, request.max_results, command_context.clone());

        // 1. Project-aware dynamic completion
        let argument_type = self.argument_type_for_completion_context(&target);
        let component =
            self.path_component_at(&request, &target, replacement_range, argument_type.as_ref());
        let (dynamic_batch, cold_pending) = DynamicCompletionProvider::observe_pending(|| {
            self.collect_dynamic_candidates_with_files(&request, &target, component.is_none())
        });
        // A ready file may look like a unique match while refs are loading
        // (git checkout). Let Tab re-read the whole batch on refresh, even
        // if the refresh finished during collection.
        // Only declared dynamic arguments wait: optional dynamic subcommands
        // (e.g. git aliases) must not hide the JSON subcommands that follow.
        if cold_pending
            && let Some(ArgumentType::Dynamic { provider, .. }) = &argument_type
            && (dynamic_batch.candidates.is_empty() || provider == "git.checkout_target")
        {
            return CompletionResult {
                disposition: CompletionDisposition::Pending,
                candidates: Vec::new(),
                framework: super::default_completion_framework(),
                replacement_range,
                path_component: None,
            };
        }
        // The pre-collection `cache_allowed` is only ever narrowed here, never
        // widened: a refresh scheduled mid-collection means this result may be
        // an old/new mix, so it must not be published even if nothing is
        // pending anymore by the time collection finishes.
        cache_allowed = cache_allowed
            && dynamic_generation == self.dynamic.refresh_generation()
            && !self.dynamic.has_pending_refresh();
        timing.mark("dynamic");
        // A Dynamic argument can be a logical value (e.g. a branch or an
        // archive member) or a path. Use the provider's typed results and
        // Git's declared mixed target alongside the explicitly path slots.
        let component = component.filter(|_| {
            !matches!(&argument_type, Some(ArgumentType::Dynamic { .. }))
                || matches!(&argument_type, Some(ArgumentType::Dynamic { provider, .. }) if provider == "git.changed_path")
                || git_subcommand_accepts_paths(&target)
                || dynamic_batch.candidates.iter().any(|c| c.candidate_type.is_path())
        });
        let has_path_component = component.is_some();
        let finish = |mut aggregator: CandidateAggregator<'_>| {
            if let Some(component) = component {
                // Keep provider values on their original whole-word contract.
                // Physical candidates are rebuilt as directories for this slot.
                aggregator
                    .collected
                    .retain(|candidate| !candidate.candidate_type.is_path());
                if let Some(component) = &component {
                    aggregator
                        .collected
                        .extend(self.directory_component_candidates(
                            component,
                            request.current_dir,
                            &target,
                        ));
                }
                let mut results = aggregator.finalize(history);
                if results.candidates.is_empty() {
                    return CompletionResult::suppressed();
                }
                results.path_component = component;
                if results
                    .candidates
                    .iter()
                    .all(|candidate| candidate.candidate_type.is_path())
                {
                    results.framework = super::default_completion_framework();
                }
                results
            } else {
                aggregator.finalize(history)
            }
        };
        if !aggregator.extend(dynamic_batch) {
            let mut results = finish(aggregator);
            timing.mark("finalize");
            results.replacement_range = replacement_range;
            if cache_allowed {
                self.store_in_cache(
                    cache_scope,
                    request.input,
                    &results.candidates,
                    results.framework,
                );
            }
            timing.finish(request.input, "dynamic_exclusive");
            return results;
        }

        // 2. JSON-based command completion
        let command_batch = if has_path_component
            && matches!(
                &argument_type,
                Some(ArgumentType::Command | ArgumentType::CommandWithArgs)
            ) {
            // The full source word explicitly contains a path separator.
            // A bare executable name from the left-side query is ineligible.
            CandidateBatch::empty()
        } else {
            self.collect_command_candidates(&request, &target)
        };
        timing.mark("json");
        // Untyped providers cannot enforce a closed value set or a path filter.
        let generic = self.generic_completion(&target);
        if !aggregator.extend(command_batch)
            || generic.owns_candidates()
            || generic == GenericCompletion::Command
            || (generic == GenericCompletion::SubcommandName && !aggregator.collected.is_empty())
        {
            let mut results = finish(aggregator);
            timing.mark("finalize");
            results.replacement_range = replacement_range;
            if cache_allowed {
                self.store_in_cache(
                    cache_scope,
                    request.input,
                    &results.candidates,
                    results.framework,
                );
            }
            timing.finish(request.input, "json_exclusive");
            return results;
        }

        // 3. External completer fallback
        // External completers interpret the original input, including `-C`.
        // Keep their cwd unchanged so they do not apply that option twice.
        let external_batch =
            self.collect_external_candidates(&source_request, &parsed_command_line);
        timing.mark("external");
        if !aggregator.extend(external_batch) {
            let mut results = finish(aggregator);
            timing.mark("finalize");
            results.replacement_range = replacement_range;
            if cache_allowed {
                self.store_in_cache(
                    cache_scope,
                    request.input,
                    &results.candidates,
                    results.framework,
                );
            }
            timing.finish(request.input, "external_exclusive");
            return results;
        }

        // 4. Optional fish-compatible fallback. This is deliberately lower priority than
        // project-aware dynamic and JSON completion, but it can supply broad fish-style
        // candidates for commands without built-in definitions.
        let mut fish_batch =
            self.collect_fish_fallback_candidates(&source_request, &parsed_command_line);
        if has_path_component {
            // Fish's text protocol does not tag regular files. An existing
            // path from its fallback must not replace the rest of the word.
            let filesystem = self.filesystem_context(source_request.current_dir);
            fish_batch.candidates.retain(|candidate| {
                !filesystem
                    .lookup_directory(&candidate.text, candidate.text.starts_with("~/"))
                    .is_file()
            });
        }
        timing.mark("fish");
        if !aggregator.extend(fish_batch) {
            let mut results = finish(aggregator);
            timing.mark("finalize");
            results.replacement_range = replacement_range;
            if cache_allowed {
                self.store_in_cache(
                    cache_scope,
                    request.input,
                    &results.candidates,
                    results.framework,
                );
            }
            timing.finish(request.input, "fish_exclusive");
            return results;
        }

        let mut results = finish(aggregator);
        timing.mark("finalize");
        results.replacement_range = replacement_range;
        if cache_allowed {
            self.store_in_cache(
                cache_scope,
                request.input,
                &results.candidates,
                results.framework,
            );
        }
        timing.finish(request.input, "complete");
        results
    }
}

#[cfg(test)]
mod cursor_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod cursor_context_tests;

#[cfg(test)]
mod identity_tests;

#[cfg(test)]
mod pm_name_tests;

#[cfg(test)]
mod filesystem_tests;

#[cfg(test)]
mod git_context_tests;

#[cfg(test)]
mod source_identity_tests;

#[cfg(test)]
mod alias_tests;

#[cfg(test)]
mod exact_cache_tests;

#[cfg(test)]
mod cold_path_tests;

#[cfg(test)]
mod ranking_tests;
