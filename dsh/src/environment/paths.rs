//! PATH lookup and command caching.

use super::Environment;
use crate::dirs::search_file;
use dsh_types::process_runtime::CommandRuntimeSnapshot;
use std::path::Path;
use std::path::PathBuf;
use tracing::debug;

#[inline]
fn command_contains_slash(cmd: &str) -> bool {
    cmd.contains('/')
}

/// An explicit pathname (`/foo`, `./foo`, `../foo`, `dir/foo`): never a PATH
/// search. The executable bit is deliberately not required here so `execve`
/// stays authoritative for permission diagnostics.
fn explicit_command_file(cmd: &str) -> Option<String> {
    let path = Path::new(cmd);
    (path.exists() && path.is_file()).then(|| cmd.to_string())
}

pub(crate) fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };

    if !metadata.is_file() {
        return false;
    }

    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

/// A PATH resolution is cacheable only when every entry is absolute.
/// Any relative/empty entry makes the result cwd-dependent.
pub(crate) fn path_lookup_is_cacheable(paths: &[String]) -> bool {
    paths.iter().all(|entry| Path::new(entry).is_absolute())
}

fn lookup_in_paths(paths: &[String], cmd: &str) -> Option<String> {
    paths
        .iter()
        .map(|dir| Path::new(dir).join(cmd))
        .find(|candidate| is_executable_file(candidate))
        .and_then(|path| path.to_str().map(str::to_string))
}

impl Environment {
    /// Build the immutable runtime snapshot one child spawn depends on.
    ///
    /// The single construction site: logical command search paths
    /// (`variable_state.paths`), the exported child environment
    /// ([`Self::child_process_env`]), and the explicitly passed cwd.
    /// Process-global `std::env::PATH` is never read, so a logically unset
    /// variable stays unset.
    pub(crate) fn command_runtime_snapshot(&self, current_dir: PathBuf) -> CommandRuntimeSnapshot {
        CommandRuntimeSnapshot::new(
            self.variable_state
                .paths
                .iter()
                .map(PathBuf::from)
                .collect(),
            self.child_process_env(),
            current_dir,
        )
    }

    /// Expand one PATH entry the way shell word expansion does.
    ///
    /// `~` / `~/...` resolve against the logical shell `HOME` so a
    /// same-session assignment is visible here; without a logical `HOME`
    /// (and for `~user` / `~user/...`) the historical `shellexpand`
    /// system-database lookup applies.
    fn expand_path_entry(&self, input: &str) -> String {
        if (input == "~" || input.starts_with("~/"))
            && let Some(home) = self.lookup_variable("HOME")
        {
            return format!("{home}{}", &input[1..]);
        }

        shellexpand::tilde(input).into_owned()
    }

    /// Insert one entry into the logical `PATH` shell variable.
    ///
    /// The canonical PATH mutation path: the current effective projection
    /// is read only to build the new value, and the write goes through
    /// [`Self::set_shell_var`] so command-location cache invalidation,
    /// `path_generation` bump, and completion re-activation happen through
    /// `refresh_derived_state("PATH")`. Callers must not mutate
    /// `variable_state.paths` directly.
    ///
    /// The existing export attribute is preserved: [`Self::set_shell_var`]
    /// never touches `exported_vars`, so an exported `PATH` stays exported
    /// (and reaches [`Self::child_process_env`]) while an unexported one
    /// stays unexported. No dedup, canonicalization, existence check, or
    /// absolutization is applied: entries are kept as strings.
    ///
    /// An out-of-range index appends at the end instead of panicking:
    /// `ShellProxy::insert_path` accepts an arbitrary index and a panic
    /// here would take the shell down.
    pub(crate) fn insert_path_entry(&mut self, index: usize, path: &str) {
        let path = self.expand_path_entry(path);

        let mut paths = self.variable_state.paths.clone();
        let index = index.min(paths.len());
        paths.insert(index, path);

        self.set_shell_var("PATH".to_string(), paths.join(":"));
    }

    /// Lookup a command in PATH with caching.
    pub fn lookup(&self, cmd: &str) -> Option<String> {
        if command_contains_slash(cmd) {
            return explicit_command_file(cmd);
        }

        let paths = &self.variable_state.paths;
        if !path_lookup_is_cacheable(paths) {
            return lookup_in_paths(paths, cmd);
        }

        let cache = &self.completion_state.command_cache;
        let cached = cache.read().get(cmd).cloned();
        let resolved = if let Some(hit) = cached.as_deref().map(Path::new)
            && let Some(parent) = hit.parent()
            && let Some(index) = paths.iter().position(|dir| {
                let dir = Path::new(dir);
                // Path equality normalizes "." and repeated separators. Only
                // the exact spelling passed to the OS identifies this hit.
                dir == parent && dir.join(cmd).as_os_str() == hit.as_os_str()
            }) {
            // An earlier candidate may have been installed or made executable
            // without changing PATH. Check in order, including on cache hits.
            if let Some(preferred) = lookup_in_paths(&paths[..index], cmd) {
                Some(preferred)
            } else if is_executable_file(hit) {
                return cached;
            } else {
                lookup_in_paths(&paths[index + 1..], cmd)
            }
        } else {
            lookup_in_paths(paths, cmd)
        };
        if let Some(path) = &resolved {
            cache.write().insert(cmd.to_owned(), path.clone());
        } else if cached.is_some() {
            cache.write().remove(cmd);
        }

        resolved
    }

    /// Lookup with a command-scoped `PATH=...` override.
    ///
    /// Slash-containing names bypass the override as explicit pathnames.
    /// An override search is always fresh: the persistent command cache is
    /// neither read nor populated.
    pub(crate) fn lookup_with_path_override(
        &self,
        cmd: &str,
        path_override: Option<&str>,
    ) -> Option<String> {
        if command_contains_slash(cmd) {
            return explicit_command_file(cmd);
        }
        if let Some(override_value) = path_override {
            let paths: Vec<String> = override_value.split(':').map(|s| s.to_string()).collect();
            return lookup_in_paths(&paths, cmd);
        }
        self.lookup(cmd)
    }

    /// Resolve an already-dispatched external command. Executable candidates
    /// retain priority; an uncached regular-file fallback lets `execve` report
    /// permission failures instead of invoking command-not-found hooks.
    /// Availability checks for auto-cd and completion keep using executable-only lookup.
    pub(crate) fn lookup_external_command(
        &self,
        cmd: &str,
        path_override: Option<&str>,
    ) -> Option<String> {
        let resolved = self.lookup_with_path_override(cmd, path_override);
        if resolved.is_some() || command_contains_slash(cmd) {
            return resolved;
        }

        let paths = path_override
            .map(|value| value.split(':').map(str::to_string).collect())
            .unwrap_or_else(|| self.variable_state.paths.clone());
        paths
            .iter()
            .map(|dir| Path::new(dir).join(cmd))
            .find(|candidate| candidate.is_file())
            .and_then(|path| path.to_str().map(str::to_string))
    }

    /// Lookup command with cache update (mutable version for cache population).
    /// Note: With the new interior mutability, this is functionally the same as lookup.
    pub fn lookup_cached(&mut self, cmd: &str) -> Option<String> {
        self.lookup(cmd)
    }

    fn lookup_path_uncached(&self, cmd: &str) -> Option<String> {
        lookup_in_paths(&self.variable_state.paths, cmd)
    }

    /// Search for a command, including fuzzy matching.
    pub fn search(&self, cmd: &str) -> Option<String> {
        if command_contains_slash(cmd) {
            return explicit_command_file(cmd);
        }
        if self.lookup_path_uncached(cmd).is_some() {
            return Some(cmd.to_string());
        }
        for path in &self.variable_state.paths {
            if let Some(file) = search_file(path, cmd) {
                return Some(file);
            }
        }
        None
    }

    /// Reload PATH from the logical shell value.
    ///
    /// `PATH` is shell state even when it is not exported: the shell looks
    /// commands up in it, while `exported_vars` alone decides whether
    /// children see it.
    pub fn reload_path(&mut self) {
        let mut paths: Vec<String> = ["/bin", "/usr/bin", "/sbin", "/usr/sbin"]
            .iter()
            .map(|s| s.to_string())
            .collect();

        // Resolve `PATH` the way the shell sees it, exported or not:
        // otherwise `PATH=...` moved the shell's own lookup only when
        // exported, and a local assignment left command lookup behind.
        if let Some(val) = self.lookup_variable("PATH") {
            paths = val.split(':').map(|s| s.to_string()).collect();
        }

        self.completion_state.path_generation = self
            .completion_state
            .path_generation
            .checked_add(1)
            .expect("logical PATH generation overflow");

        if self.isolated_projection {
            // Stage PATH updates project locally; completion's global generation
            // and background prewarming belong to the live session only.
            self.variable_state.paths = paths;
            self.completion_state.command_cache.write().clear();
            return;
        }

        if paths == self.variable_state.paths {
            // Bulk snapshot restore assigns `variable_state.paths` directly
            // before rebuilding projections. Re-activate even when the value
            // already matches so a worker from the pre-restore PATH generation
            // cannot publish into the restored logical state.
            let _ = crate::completion::generator::activate_system_command_cache(&paths);
            return;
        }

        self.variable_state.paths = paths;
        // Clear command cache when PATH changes.
        self.completion_state.command_cache.write().clear();
        // Activation invalidates the previous generation before the background
        // scan starts; an older worker can no longer publish into the new one.
        self.prewarm_executables();
    }

    /// Reload Z_EXCLUDE from the logical shell value.
    pub fn reload_z_exclude(&mut self) {
        self.variable_state.z_exclude = self
            .lookup_variable("Z_EXCLUDE")
            .map(|val| val.split(':').map(|s| s.to_string()).collect())
            .unwrap_or_default();
    }

    /// Clear the command lookup cache.
    pub fn clear_command_cache(&mut self) {
        self.completion_state.command_cache.get_mut().clear();
    }

    /// Prewarm executable names from a logical PATH snapshot.
    ///
    /// Scan on a worker so callers may hold the Environment write lock while
    /// PATH is being reloaded. Workers share only projection state and never
    /// acquire the Environment lock.
    pub fn prewarm_executables(&self) {
        if !self.isolated_projection && !path_lookup_is_cacheable(&self.variable_state.paths) {
            crate::completion::generator::activate_system_command_cache(&self.variable_state.paths);
            let mut state = self.completion_state.path_ghost.lock();
            *state = super::path_ghost::PathGhost::uninitialized_for(
                self.variable_state.paths.clone(),
                state.take_notifier(),
            );
            self.completion_state.executable_names.write().clear();
            return;
        }
        // A disk hit already supplies suggestions. Refresh on the existing
        // worker without competing with the first key on extra scan threads.
        if self.has_ready_path_names() {
            self.start_path_ghost_refresh(super::executable_scan::refresh_cached);
        } else {
            self.start_path_ghost_refresh(super::collect_executables_checked);
        }
    }

    /// Set the prewarmed executable names (called after background collection).
    pub fn set_executable_names(&mut self, names: Vec<String>) {
        debug!("Setting {} prewarmed executable names", names.len());
        *self.completion_state.executable_names.write() = names;
        self.mark_path_ghost_ready();
    }

    /// Find a strictly longer executable name for inline completion. Look
    /// past an exact match while preserving the execution lookup contract.
    pub(crate) fn search_prefix_extension(
        &self,
        prefix: &str,
        cwd: &Path,
        eligible: impl Fn(&str) -> bool,
    ) -> Option<String> {
        if path_lookup_is_cacheable(&self.variable_state.paths) {
            if self.invocation.interactive && !self.isolated_projection {
                self.ensure_path_ghost_scan();
            }
            let names = self.completion_state.executable_names.read();
            if !names.is_empty() || (self.invocation.interactive && !self.isolated_projection) {
                let start = names.partition_point(|name| name.as_str() <= prefix);
                return names[start..]
                    .iter()
                    .take_while(|name| name.starts_with(prefix))
                    .find(|name| !name.chars().any(char::is_control) && eligible(name))
                    .cloned();
            }
        }

        self.variable_state
            .paths
            .iter()
            .find_map(|path| crate::dirs::search_file_extension(&cwd.join(path), prefix, &eligible))
    }

    /// Search for an executable name by prefix using the prewarmed cache.
    /// Returns the first matching executable name, or None if not found.
    pub fn search_prefix(&self, prefix: &str) -> Option<String> {
        // Relative/empty PATH entries and explicit paths retain synchronous cwd semantics.
        if !path_lookup_is_cacheable(&self.variable_state.paths) || command_contains_slash(prefix) {
            return self.search(prefix);
        }
        if self.invocation.interactive && !self.isolated_projection {
            self.ensure_path_ghost_scan();
            let names = self.completion_state.executable_names.read();
            let start = names.partition_point(|name| name.as_str() < prefix);
            return names
                .get(start)
                .filter(|name| name.starts_with(prefix))
                .cloned();
        }
        let names = self.completion_state.executable_names.read();
        if !names.is_empty() {
            // Binary search for the first name >= prefix
            let start = names.partition_point(|name| name.as_str() < prefix);
            if start < names.len() && names[start].starts_with(prefix) {
                return Some(names[start].clone());
            }
            return None;
        }
        drop(names);

        // Do not hold the projection read lock across the synchronous fallback:
        // generation-checked workers publish while holding the global cache read
        // lock, so an I/O-bound holder here would convoy PATH activation.
        self.search(prefix)
    }
}
