//! Cached filesystem and PATH candidates for the legacy Tab fallback.

use super::{
    Candidate, CompletionFrameworkKind, CompletionSelection, Repl, select_completion_items,
};
use crate::completion::cache::CompletionCache;
use crate::completion::commands::get_commands;
use crate::completion::fuzzy::fuzzy_match_score;
use crate::completion::session_commands::session_command_names;
use std::collections::HashSet;
use std::fs::read_dir;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tracing::debug;

const LEGACY_CACHE_TTL_MS: u64 = 3000;
static LEGACY_COMPLETION_CACHE: LazyLock<CompletionCache<Candidate>> =
    LazyLock::new(|| CompletionCache::new(Duration::from_millis(LEGACY_CACHE_TTL_MS)));

pub(super) async fn completion_from_current_with_prompt(
    repl: &Repl<'_>,
    snapshot: LegacyCompletionSnapshot,
    query: Option<&str>,
    raw_token: Option<&str>,
    prompt_text: &str,
    input_text: &str,
    framework: CompletionFrameworkKind,
) -> CompletionSelection {
    let raw_query = query.unwrap_or_default();
    let query = crate::completion::shell_path::decode_literal_word(raw_query);
    let bare_command = snapshot.command && !query.contains('/') && query != "~";
    let allow_aliases = aliases_enabled(raw_token);
    let mut names = if bare_command {
        session_command_names(
            repl.shell,
            allow_aliases,
            snapshot.assignment_shadowed.is_some(),
            |name| fuzzy_match_score(name, &query).is_some(),
        )
    } else {
        Vec::new()
    };
    let snapshot = LegacyCompletionSnapshot {
        session_prefix: names
            .iter()
            .any(|item| item.get_display_name().starts_with(&query)),
        ..snapshot
    };
    let observed = snapshot
        .system
        .as_ref()
        .map(|_| crate::completion::generators::system::system_command_scan_status());
    let Some(mut data) =
        cached_current_context_candidates(&snapshot, raw_query, &LEGACY_COMPLETION_CACHE).await
    else {
        return CompletionSelection::None;
    };
    if bare_command {
        if let (Some(before), Some((_, runtime))) = (observed, &snapshot.system) {
            use crate::completion::generators::system::system_command_scan_status;
            let after = system_command_scan_status();
            if before.generation != after.generation {
                return CompletionSelection::None;
            }
            if before.published != after.published {
                let Some(settled) = cached_current_context_candidates(
                    &snapshot,
                    raw_query,
                    &LEGACY_COMPLETION_CACHE,
                )
                .await
                else {
                    return CompletionSelection::None;
                };
                data = settled;
                if system_command_scan_status() != after {
                    return CompletionSelection::None;
                }
            }
            if after.pending.is_some() && data.items.iter().any(is_directory) {
                // A legacy cache hit can skip the generator. Renew this
                // Tab's receipt so repeated Tab retains the scanning hint.
                runtime.record_path_request(after);
                return CompletionSelection::None;
            }
        }
        names.append(&mut data.items);
        data.items = merge_bare_command_candidates(names, &query);
    }
    let mut items =
        crate::completion::shell_path::prepare_tab_candidates_for_token(data.items, raw_token);
    if bare_command && !allow_aliases {
        // Escapes and mixed quotes can normalize to a bare word. Preserve
        // the original bypass if that spelling would now activate an alias.
        let environment = repl.shell.environment.read();
        for item in &mut items {
            if let Candidate::Prepared {
                candidate,
                insertion,
            } = item
                && candidate.get_display_name() == insertion
                && environment.variable_state.alias.contains_key(insertion)
            {
                *insertion = crate::completion::shell_path::ShellPathToken::from_raw(r#""""#)
                    .encode(insertion);
            }
        }
    }
    // A path query is normally omitted to avoid filtering a second time.
    // A singleton still needs the original match for the confirmation decision.
    if items.len() == 1 {
        return super::select_word_completion(
            items,
            &snapshot.expand_home(raw_query),
            prompt_text,
            input_text,
            framework,
        );
    }
    select_completion_items(
        items,
        data.selection_query.as_deref(),
        prompt_text,
        input_text,
        framework,
    )
}

pub(in crate::completion) fn aliases_enabled(raw_token: Option<&str>) -> bool {
    raw_token.is_none_or(|raw| crate::completion::shell_path::decode_literal_word(raw) == raw)
}

fn is_directory(item: &Candidate) -> bool {
    matches!(item, Candidate::File { is_dir: true, .. })
}

fn merge_bare_command_candidates(mut items: Vec<Candidate>, query: &str) -> Vec<Candidate> {
    let mut command_names = HashSet::new();
    for item in &items {
        if !is_directory(item) {
            command_names.insert(item.get_display_name().to_owned());
        }
    }
    for item in &mut items {
        if let Candidate::File { path, is_dir: true } = item
            && command_names.contains(path.as_str())
            && !path.ends_with('/')
        {
            path.push('/');
        }
    }
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert(item.get_display_name().to_owned()));
    if items
        .iter()
        .any(|item| item.get_display_name().starts_with(query))
    {
        items.retain(|item| item.get_display_name().starts_with(query));
    }
    items
}

/// The cache identity and collection inputs come from the same logical state.
/// This static cache also serves distinct Environment instances, so PATH's
/// actual values are included alongside its per-Environment generation.
pub(super) struct LegacyCompletionSnapshot {
    runtime: dsh_types::process_runtime::CommandRuntimeSnapshot,
    home: Option<String>,
    pub(super) path_generation: u64,
    command: bool,
    scoped_commands: Option<ScopedCommands>,
    assignment_shadowed: Option<HashSet<String>>,
    pub(super) session_prefix: bool,
    pub(super) system: Option<(
        crate::completion::generator::SystemCommandCacheTicket,
        Arc<crate::completion::dynamic::CompletionRuntime>,
    )>,
}

struct ScopedCommands {
    names: Vec<String>,
    complete: bool,
}

impl LegacyCompletionSnapshot {
    pub(super) fn capture(repl: &Repl<'_>, cwd: &Path, command: bool) -> Self {
        let environment = repl.shell.environment.read();
        let mut snapshot =
            Self::from_environment(&environment, cwd.to_path_buf()).for_command(command);
        if command && environment.invocation.interactive {
            let filesystem = crate::completion::generators::filesystem::FileSystemContext::new(
                cwd,
                snapshot.home.clone(),
            );
            let ticket = crate::completion::generators::system::activate_system_command_cache_at(
                &environment.variable_state.paths,
                &filesystem,
            );
            snapshot.system = Some((ticket, repl.completion_ui.integrated_completion.runtime()));
        }
        snapshot
    }

    pub(super) fn scoped(
        repl: &Repl<'_>,
        cwd: &Path,
        (names, complete): (&[String], bool),
        raw_query: &str,
        raw_token: Option<&str>,
    ) -> Self {
        let mut snapshot =
            Self::from_environment(&repl.shell.environment.read(), cwd.to_path_buf())
                .for_command(true);
        let query = crate::completion::shell_path::decode_literal_word(raw_query);
        snapshot.set_assignment_context(repl, raw_query, raw_token);
        snapshot.scoped_commands = Some(ScopedCommands {
            names: names
                .iter()
                .filter(|name| fuzzy_match_score(name, &query).is_some())
                .cloned()
                .collect(),
            complete,
        });
        snapshot
    }

    pub(super) fn set_assignment_context(
        &mut self,
        repl: &Repl<'_>,
        raw_query: &str,
        raw_token: Option<&str>,
    ) {
        let query = crate::completion::shell_path::decode_literal_word(raw_query);
        self.assignment_shadowed = Some(
            session_command_names(repl.shell, aliases_enabled(raw_token), false, |name| {
                fuzzy_match_score(name, &query).is_some()
            })
            .into_iter()
            .map(|item| item.get_display_name().to_owned())
            .collect(),
        );
    }

    pub(super) fn from_environment(
        environment: &crate::environment::Environment,
        cwd: PathBuf,
    ) -> Self {
        Self {
            runtime: environment.command_runtime_snapshot(cwd),
            home: environment.lookup_variable("HOME"),
            path_generation: environment.completion_state.path_generation,
            command: false,
            scoped_commands: None,
            assignment_shadowed: None,
            session_prefix: false,
            system: None,
        }
    }

    pub(super) fn for_command(mut self, command: bool) -> Self {
        self.command = command;
        self
    }

    pub(super) fn cache_scope(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut scope = std::collections::hash_map::DefaultHasher::new();
        self.runtime.current_dir().hash(&mut scope);
        self.home.hash(&mut scope);
        self.command.hash(&mut scope);
        self.session_prefix.hash(&mut scope);
        self.runtime.command_search_paths().hash(&mut scope);
        self.path_generation.hash(&mut scope);
        if self.system.is_some() {
            crate::completion::generators::system::system_command_cache_revision().hash(&mut scope);
        }
        scope.finish()
    }

    fn expand_home(&self, raw_query: &str) -> String {
        let query = crate::completion::shell_path::decode_literal_word(raw_query);
        if (raw_query == "~" || raw_query.starts_with("~/"))
            && let Some(home) = &self.home
        {
            format!("{home}{}", &query[1..])
        } else {
            // Logical unset is final: do not rediscover process-global HOME.
            query
        }
    }
}

pub(super) async fn cached_current_context_candidates(
    snapshot: &LegacyCompletionSnapshot,
    raw_query: &str,
    cache: &CompletionCache<Candidate>,
) -> Option<CurrentCompletionData> {
    // The local PATH name list already has a request-scoped cache. Recompute
    // the filesystem merge so there is no shared upper result keyed on it.
    if snapshot.scoped_commands.is_some() || snapshot.assignment_shadowed.is_some() {
        return collect_current_context_candidates(snapshot, raw_query).await;
    }
    let scope = snapshot.cache_scope();
    // A longer query can cross into an explicit path or match a different
    // subset of fuzzy candidates, so cache only the exact source spelling.
    if let Some(hit) = cache.lookup_scoped_exact(scope, raw_query) {
        return Some(CurrentCompletionData {
            items: hit.candidates,
            selection_query: selection_query(snapshot, raw_query),
        });
    }
    let data = collect_current_context_candidates(snapshot, raw_query).await?;
    if !data.items.is_empty()
        && snapshot.system.as_ref().is_none_or(|_| {
            crate::completion::generators::system::system_command_scan_status()
                .pending
                .is_none()
                && snapshot.cache_scope() == scope
        })
    {
        cache.set_scoped(scope, raw_query.to_string(), data.items.clone());
    }
    Some(data)
}

#[derive(Debug, Clone)]
pub(super) struct CurrentCompletionData {
    pub(super) items: Vec<Candidate>,
    selection_query: Option<String>,
}

pub(super) async fn collect_current_context_candidates(
    snapshot: &LegacyCompletionSnapshot,
    raw_query: &str,
) -> Option<CurrentCompletionData> {
    let current_dir = snapshot.runtime.current_dir();
    let query = crate::completion::shell_path::decode_literal_word(raw_query);
    let expanded = snapshot.expand_home(raw_query);
    let expanded_path = Path::new(&expanded);
    let lookup_path = current_dir.join(expanded_path);

    // Decide whether an exact directory match should descend only after
    // considering the executable names in the same command slot.
    let bare_command = snapshot.command && !query.contains('/') && query != "~";
    let exact_directory = !expanded.is_empty() && lookup_path.is_dir();
    let path_revision = snapshot
        .system
        .as_ref()
        .map(|_| crate::completion::generators::system::system_command_scan_status());
    let mut commands = if bare_command {
        collect_path_commands(snapshot, &query).await
    } else {
        Vec::new()
    };
    if exact_directory
        && bare_command
        && let Some(before) = path_revision
    {
        let after = crate::completion::generators::system::system_command_scan_status();
        if after.pending.is_some() || before.generation != after.generation {
            // A concurrent scan may discover more matches. Let the
            // normal PATH feedback surface the settled publication.
            return None;
        }
        if before.published != after.published {
            // Publication may have raced with candidate collection. The
            // settled snapshot is available now, so read it once more.
            commands = collect_path_commands(snapshot, &query).await;
        }
    }
    let command_prefix = snapshot.session_prefix
        || commands
            .iter()
            .any(|candidate| candidate.get_display_name().starts_with(&query));
    let directory_needs_slash = |name: &str| {
        snapshot
            .scoped_commands
            .as_ref()
            .is_some_and(|scoped| !scoped.complete)
            || snapshot
                .assignment_shadowed
                .as_ref()
                .is_some_and(|shadowed| shadowed.contains(name))
    };
    let descend = exact_directory && !command_prefix && !directory_needs_slash(&query);

    let (search_path, path_query) = if descend || expanded.ends_with('/') {
        (expanded_path, "")
    } else if let (Some(parent), Some(name)) = (expanded_path.parent(), expanded_path.file_name()) {
        (parent, name.to_str()?)
    } else {
        (expanded_path, "")
    };

    // Canonicalize the path for consistent resolution
    let lookup_dir = current_dir.join(search_path);
    let canonical_path = lookup_dir.canonicalize().unwrap_or(lookup_dir);
    let search_path_str = search_path.to_str()?.to_string();

    // Bare command names resolve through the session/PATH. Directories also
    // work through implicit cd. Files need an explicit path here.
    let command_files = snapshot.command.then_some(query.contains('/'));
    let mut items = get_file_completions_with_filter(
        &canonical_path,
        &search_path_str,
        (!path_query.is_empty()).then_some(path_query),
        command_files,
    )
    .await;

    if !descend {
        if bare_command {
            for item in &mut items {
                if let Candidate::File { path, is_dir: true } = item
                    && (directory_needs_slash(path)
                        || (exact_directory && command_prefix && path == &query))
                {
                    // Keep the directory explicit when execution could
                    // interpret its bare name as a different command.
                    path.push('/');
                }
            }
        }
        commands.append(&mut items);
        items = commands;
    }
    Some(CurrentCompletionData {
        items,
        selection_query: selection_query(snapshot, raw_query),
    })
}

fn selection_query(snapshot: &LegacyCompletionSnapshot, raw_query: &str) -> Option<String> {
    let query = snapshot.expand_home(raw_query);
    // Files are already filtered by their last component. Omitting a path
    // query here avoids filtering their full display names a second time.
    (!query.contains('/')).then_some(query)
}

async fn collect_path_commands(snapshot: &LegacyCompletionSnapshot, query: &str) -> Vec<Candidate> {
    let mut commands = collect_path_names(snapshot, query).await;
    if let Some(shadowed) = &snapshot.assignment_shadowed {
        commands.retain(|candidate| !shadowed.contains(candidate.get_display_name()));
    }
    commands
}

async fn collect_path_names(snapshot: &LegacyCompletionSnapshot, query: &str) -> Vec<Candidate> {
    if let Some(scoped) = &snapshot.scoped_commands {
        return scoped
            .names
            .iter()
            .map(|name| Candidate::Item(name.clone(), "(command)".into()))
            .collect();
    }
    if let Some((ticket, runtime)) = &snapshot.system {
        return crate::completion::generators::system::SystemCommandGenerator::from_activation(
            ticket.clone(),
        )
        .generate_in_background(query, runtime.clone(), usize::MAX)
        .into_iter()
        .map(|candidate| Candidate::Item(candidate.text, "(command)".into()))
        .collect();
    }

    // Anchor relative/empty PATH entries before crossing the worker boundary.
    let paths: Vec<String> = snapshot
        .runtime
        .command_search_paths()
        .iter()
        .map(|path| {
            snapshot
                .runtime
                .current_dir()
                .join(path)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let query = query.to_owned();
    tokio::task::spawn_blocking(move || get_commands(&paths, &query))
        .await
        .unwrap_or_default()
}

async fn get_file_completions_with_filter(
    dir: &Path,
    prefix: &str,
    filter_prefix: Option<&str>,
    command_files: Option<bool>,
) -> Vec<Candidate> {
    let dir_owned = dir.to_path_buf();
    let prefix_owned = prefix.to_string();
    let filter_prefix_owned = filter_prefix.map(|s| s.to_string());

    tokio::task::spawn_blocking(move || {
        collect_legacy_files(
            &dir_owned,
            &prefix_owned,
            filter_prefix_owned.as_deref(),
            command_files,
        )
    })
    .await
    .unwrap_or_default()
}

#[cfg(test)]
pub(super) fn get_file_completions_with_filter_sync(
    dir: &str,
    prefix: &str,
    filter_prefix: Option<&str>,
) -> Vec<Candidate> {
    collect_legacy_files(Path::new(dir), prefix, filter_prefix, None)
}

fn collect_legacy_files(
    dir: &Path,
    prefix: &str,
    filter_prefix: Option<&str>,
    command_files: Option<bool>,
) -> Vec<Candidate> {
    debug!(
        "get_file_completions_with_filter: dir={:?}, prefix={}, filter_prefix={:?}",
        dir, prefix, filter_prefix
    );
    let mut candidates = Vec::new();
    let prefix = if !prefix.is_empty() && !prefix.ends_with('/') {
        format!("{prefix}/")
    } else {
        prefix.to_string()
    };

    debug!("reading directory: {:?}", dir);
    match read_dir(dir) {
        Ok(entries) => {
            let mut entries: Vec<std::fs::DirEntry> = entries.flatten().collect();
            entries.sort_by_key(|x| x.file_name());

            for entry in entries {
                // Handle potential errors when getting file name
                let file_name_os = entry.file_name();
                let file_name = match file_name_os.to_str() {
                    Some(name) => name,
                    None => {
                        // Skip entries with non-UTF-8 names
                        continue;
                    }
                };

                // Handle potential errors when getting file type
                // Apply prefix filter if provided
                if let Some(filter) = filter_prefix
                    && fuzzy_match_score(file_name, filter).is_none()
                {
                    continue;
                }

                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let is_dir =
                    file_type.is_dir() || (file_type.is_symlink() && entry.path().is_dir());
                if !is_dir
                    && let Some(explicit) = command_files
                    && (!explicit || !crate::environment::is_executable_file(&entry.path()))
                {
                    continue;
                }
                candidates.push(Candidate::File {
                    path: format!("{prefix}{file_name}"),
                    is_dir,
                });
            }
        }
        Err(_err) => {}
    }

    candidates
}
