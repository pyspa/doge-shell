//! Environment module for shell configuration and state.
//!
//! This module provides the core `Environment` struct that holds:
//! - PATH and command lookup
//! - Variables and exports
//! - Aliases and abbreviations
//! - MCP server configuration
//! - Input preferences
//!
//! # Module Structure
//!
//! - [`paths`] - PATH lookup and command caching
//! - [`variables`] - Variable and alias resolution  
//! - [`mcp`] - MCP server management
//! - [`preferences`] - Input preferences and settings

pub mod child_snapshot;
mod executable_scan;
mod mcp;
mod path_ghost;
mod paths;
pub(crate) use paths::is_executable_file;
mod preferences;
mod stage_expansion;
pub(crate) mod variables;

#[cfg(test)]
mod tests;

use crate::ai_features::AiService;
use crate::direnv::DirEnvironment;
use crate::history::CommandLedgerMode;
use crate::secrets::SecretManager;
use crate::shell::APP_NAME;
use crate::suggestion::InputPreferences;
use anyhow::Context as _;
use anyhow::Result;
use dsh_builtin::McpManager;
use dsh_openai::ChatGptClient;
use dsh_types::command_block::CommandBlockHistory;
use dsh_types::mcp::McpServerConfig;
use dsh_types::output_history::OutputHistory;
use dsh_types::shell_options::ShellOptions;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use tracing::debug;

const EXECUTABLE_CACHE_FILE: &str = "executable_names.json";

/// Hook called when the current directory changes.
pub trait ChangePwdHook: Send + Sync {
    fn call(&self, pwd: &std::path::Path, env: Arc<RwLock<Environment>>) -> Result<()>;
}

/// Shell environment configuration and state.
pub(crate) struct VariableState {
    pub(crate) alias: variables::Aliases,
    pub(crate) abbreviations: HashMap<String, String>,
    pub(crate) command_abbreviations: HashMap<String, HashMap<String, String>>,
    pub(crate) command_ledger_mode: CommandLedgerMode,
    pub(crate) paths: Vec<String>,
    /// The single value storage for every shell variable. The startup
    /// process environment is imported here once; after that this map is
    /// authoritative and the process environment is never re-read for
    /// shell state.
    pub(crate) variables: HashMap<String, String>,
    /// Export attribute only, never a second value store. A name present
    /// here (and with a value in `variables`) is materialized into child
    /// environments.
    pub(crate) exported_vars: HashSet<String>,
    pub(crate) direnv_roots: Vec<DirEnvironment>,
    pub(crate) chpwd_hooks: Vec<Box<dyn ChangePwdHook + Send + Sync>>,
    pub(crate) z_exclude: Vec<String>,
    /// User key bindings from `config.lisp`, layered over the built-in table.
    ///
    /// Lives here rather than in `Repl` because `config.lisp` runs before the
    /// REPL exists, and alongside `abbreviations` because it is configuration
    /// with the same lifecycle — including being rolled back by
    /// `EnvironmentSnapshot` when the config fails to load.
    pub(crate) keybindings: crate::repl::keybind::KeyBindings,
}

pub(crate) struct PolicyState {
    /// Commands the operator configured, via `(chat-execute-add ...)` or the
    /// `execute` tool's JSON config. Both the shell's own safety check and the
    /// chat agent honour these.
    pub(crate) execute_allowlist: Arc<RwLock<Vec<String>>>,
    /// Commands the user waved through with "always" at an interactive safety
    /// prompt.
    ///
    /// Kept apart from `execute_allowlist` because that list is also the chat
    /// agent's permission set: while the two shared one store, approving your
    /// own `rm -rf build` at the prompt silently handed the same command to the
    /// AI for the rest of the session.
    pub(crate) shell_always_allowlist: Arc<RwLock<Vec<String>>>,
    /// Commands the user approved with "always" for the *agent*, this session.
    /// Never consulted for commands the user types.
    pub(crate) agent_session_allowlist: Arc<RwLock<Vec<String>>>,
    pub(crate) safety_level: Arc<RwLock<crate::safety::SafetyLevel>>,
    pub(crate) secret_manager: SecretManager,
}

pub(crate) struct IntegrationState {
    pub(crate) mcp_servers: Vec<McpServerConfig>,
    pub(crate) mcp_manager: Arc<RwLock<McpManager>>,
    /// `AI_MESSAGE_LANG`, shared with `LiveAiService`.
    ///
    /// A slot rather than a lookup because the service outlives any one borrow
    /// of the environment, and giving it the environment back would make a
    /// reference cycle - the environment holds the service.
    pub(crate) response_language: Arc<RwLock<Option<String>>>,
    /// `AI_CHAT_MODEL`/`OPENAI_MODEL`, shared with `LiveAiService` and the
    /// ghost-text backend. `None` means "leave it to the client's own
    /// default", which is what `OpenAiConfig` already resolved at startup.
    /// Same slot-not-lookup shape as `response_language`, and for the same
    /// reason.
    pub(crate) chat_model: Arc<RwLock<Option<String>>>,
    /// The shell-side API client, shared by `LiveAiService` (through
    /// `SharedChatClient`) and the ghost-text backend.
    ///
    /// A slot rather than a value because a `ChatGptClient` snapshots its
    /// key, endpoint, and timeouts at construction: `reload_ai_client`
    /// swaps in a freshly resolved client whenever those variables change,
    /// and every holder follows without being rebuilt. `None` means no key
    /// is configured.
    pub(crate) ai_client: Arc<RwLock<Option<Arc<ChatGptClient>>>>,
    pub(crate) ai_service: Option<Arc<dyn AiService + Send + Sync>>,
    /// Agent lifecycle reporting (idle/working/blocked), forwarded to
    /// whatever external backend `agent_lifecycle::activate` chose. Always a
    /// valid, `NullReporter`-backed value until (and unless) `run_interactive`
    /// upgrades it - same "always a slot, never an `Option`" shape as
    /// `mcp_manager`/`response_language` above.
    pub(crate) lifecycle: Arc<crate::agent_lifecycle::AgentLifecycleManager>,
}

pub(crate) struct SessionOutputState {
    pub(crate) output_history: OutputHistory,
    pub(crate) command_blocks: CommandBlockHistory,
    pub(crate) verification: dsh_builtin::task::verification::Session,
}

pub(crate) struct CompletionState {
    pub(crate) input_preferences: InputPreferences,
    pub(crate) command_cache: RwLock<HashMap<String, String>>,
    pub(crate) executable_names: Arc<RwLock<Vec<String>>>,
    pub(crate) path_ghost: Arc<parking_lot::Mutex<path_ghost::PathGhost>>,
    /// Monotonic logical-PATH activation counter for generation-scoped caches.
    pub(crate) path_generation: u64,
}

/// Read-only invocation state, independent of user variables and child process env.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct InvocationParameters {
    /// Explicit invocation mode, not inferred from physical TTY capability.
    #[serde(default)]
    pub interactive: bool,
    /// Keep history and diagnostics off disk, including in re-exec helpers.
    #[serde(default)]
    pub private: bool,
    pub argv0: String,
    pub positional: Vec<String>,
}

impl Default for InvocationParameters {
    fn default() -> Self {
        Self {
            interactive: false,
            private: false,
            argv0: "dogesh".into(),
            positional: Vec::new(),
        }
    }
}

pub struct Environment {
    pub(crate) invocation: InvocationParameters,
    /// In-process stage state projects setters locally: no session-wide cache
    /// activation or AI invalidation. Re-exec helpers have their own process.
    pub(crate) isolated_projection: bool,
    /// Plain read-only OUT/ERR view for isolated expansion; not helper wire data.
    pub(crate) expansion_output: Option<HashMap<String, String>>,
    /// Exit status of the last command, for `$?`.
    ///
    /// Deliberately outside `variable_state`: this is runtime state, and
    /// `EnvironmentSnapshot` rolls back *configuration* only — restoring a
    /// stale exit status after a failed config reload would be wrong.
    pub(crate) last_exit_status: i32,
    /// PID of the most recently launched asynchronous job, for `$!`.
    ///
    /// Parameter-expansion state only: like `last_exit_status`, it lives
    /// outside `variable_state` so user variables can never shadow the `!`
    /// special parameter. Wait ownership itself lives in
    /// `Shell::known_async`, never here.
    pub(crate) last_async_pid: Option<i32>,
    pub(crate) variable_state: VariableState,
    pub(crate) policy_state: PolicyState,
    pub(crate) integration_state: IntegrationState,
    pub(crate) session_output_state: SessionOutputState,
    pub(crate) completion_state: CompletionState,
    /// The `pushd`/`popd` directory stack, bash-style: slot 0 is always the
    /// current directory.
    ///
    /// `changepwd` keeps slot 0 in sync, so plain `cd` replaces the top without
    /// disturbing what is underneath — and `dirs -v` numbering lines up with
    /// `cd -N`. Empty until the first directory change; `dirs` then falls back
    /// to `$PWD`.
    ///
    /// Deliberately outside `variable_state`: this is runtime navigation state,
    /// not configuration, so `EnvironmentSnapshot` must not roll it back when
    /// `config.lisp` fails.
    pub(crate) dir_stack: Vec<String>,
    /// Periodic tasks registered with `sched`.
    ///
    /// Refreshed by the session's cron runner after every scan
    /// (`dsh/src/cron/runner.rs`) so the status line can show it without any
    /// I/O of its own. Not rolled back by `EnvironmentSnapshot`: it mirrors
    /// the cron store's on-disk state, which config.lisp failing does not
    /// undo.
    pub(crate) cron_health: Arc<RwLock<dsh_types::cron::job::CronHealth>>,
    /// The same idea as `cron_health`, refreshed by
    /// `dsh/src/agent/watch.rs`'s background poller instead of cron's
    /// runner.
    /// Rendered notice lines (`dsh/src/agent/notice.rs`) waiting to be
    /// printed above the prompt. The watcher pushes; `handle_background_tick`
    /// (`dsh/src/repl/loop_handlers.rs`) drains it every tick, so this is
    /// never read anywhere that would do its own I/O.
    /// Flags if the shell is currently in startup mode (e.g. running config.lisp)
    pub(crate) startup_mode: bool,
    /// POSIX `set -o` option state. Plain `Copy` value, never stored in
    /// `variables`/`exported_vars`: it is shell
    /// configuration, not process environment.
    pub(crate) shell_options: ShellOptions,
}

fn parse_z_exclude_from_vars(vars: &HashMap<String, String>) -> Vec<String> {
    vars.get("Z_EXCLUDE")
        .map(|val| val.split(':').map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

impl Environment {
    pub(crate) fn invocation(&self) -> &InvocationParameters {
        &self.invocation
    }

    pub(crate) fn command_ledger_mode(&self) -> crate::history::CommandLedgerMode {
        if self.invocation.private {
            crate::history::CommandLedgerMode::Off
        } else {
            self.variable_state.command_ledger_mode
        }
    }

    /// Create a new environment with default settings.
    ///
    /// Import every inherited UTF-8 name/value pair once and mark it
    /// exported. After this, `Environment` is authoritative.
    pub fn new() -> Arc<RwLock<Self>> {
        Self::new_with_projection(false)
    }

    /// Create an environment fixture without importing the test runner's
    /// process environment.
    #[cfg(test)]
    pub(crate) fn new_synthetic() -> Arc<RwLock<Self>> {
        Self::new_with_variables(true, HashMap::new())
    }

    /// A private host may rebuild frozen projections without activating the
    /// foreground shell's process-wide completion or read-only AI caches.
    pub(crate) fn new_isolated() -> Arc<RwLock<Self>> {
        Self::new_with_projection(true)
    }

    fn new_with_projection(isolated_projection: bool) -> Arc<RwLock<Self>> {
        // Unix permits arbitrary bytes. Skip only entries our String-based
        // environment cannot represent, without inventing names or values.
        let variables = env::vars_os()
            .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
            .collect();
        Self::new_with_variables(isolated_projection, variables)
    }

    fn new_with_variables(
        isolated_projection: bool,
        variables: HashMap<String, String>,
    ) -> Arc<RwLock<Self>> {
        let exported_vars: HashSet<String> = variables.keys().cloned().collect();
        let z_exclude = parse_z_exclude_from_vars(&variables);
        let mut paths = ["/bin", "/usr/bin", "/sbin", "/usr/sbin"]
            .iter()
            .map(|s| s.to_string())
            .collect();

        if let Some(val) = variables.get("PATH") {
            paths = val.split(':').map(|s| s.to_string()).collect();
        }

        debug!("default path {:?}", &paths);

        let env_arc = Arc::new(RwLock::new(Environment {
            isolated_projection,
            expansion_output: None,
            invocation: InvocationParameters::default(),
            last_exit_status: 0,
            last_async_pid: None,
            variable_state: VariableState {
                alias: variables::Aliases::default(),
                abbreviations: HashMap::new(),
                command_abbreviations: HashMap::new(),
                command_ledger_mode: CommandLedgerMode::Off,
                variables,
                exported_vars,
                paths,
                direnv_roots: Vec::new(),
                chpwd_hooks: Vec::new(),
                z_exclude,
                keybindings: crate::repl::keybind::KeyBindings::with_defaults(),
            },
            policy_state: PolicyState {
                execute_allowlist: Arc::new(RwLock::new(Vec::new())),
                shell_always_allowlist: Arc::new(RwLock::new(Vec::new())),
                agent_session_allowlist: Arc::new(RwLock::new(Vec::new())),
                safety_level: Arc::new(RwLock::new(crate::safety::SafetyLevel::Normal)),
                secret_manager: SecretManager::new(),
            },
            integration_state: IntegrationState {
                mcp_servers: Vec::new(),
                mcp_manager: Arc::new(RwLock::new(McpManager::default())),
                response_language: Arc::new(RwLock::new(None)),
                chat_model: Arc::new(RwLock::new(None)),
                ai_client: Arc::new(RwLock::new(None)),
                ai_service: None,
                lifecycle: crate::agent_lifecycle::AgentLifecycleManager::null(),
            },
            session_output_state: SessionOutputState {
                output_history: OutputHistory::new(),
                command_blocks: CommandBlockHistory::new(),
                verification: Default::default(),
            },
            completion_state: CompletionState {
                input_preferences: InputPreferences::default(),
                command_cache: RwLock::new(HashMap::new()),
                executable_names: Arc::new(RwLock::new(Vec::new())),
                path_ghost: Arc::new(parking_lot::Mutex::new(path_ghost::PathGhost::default())),
                path_generation: 0,
            },
            dir_stack: Vec::new(),
            cron_health: Arc::new(RwLock::new(dsh_types::cron::job::CronHealth::default())),
            startup_mode: false,
            shell_options: ShellOptions::default(),
        }));

        {
            // Seed the level from the inherited environment before publishing the
            // variable. Writing "normal" unconditionally shadowed an inherited
            // `SAFETY_LEVEL=strict` in the shell variable map, so starting dsh
            // from a hardened parent shell silently dropped back to normal.
            // Inherited names are already exported; a fresh default must not
            // become exported on its own.
            let mut env = env_arc.write();
            let had_inherited = env.variable_state.variables.contains_key("SAFETY_LEVEL");
            let inherited = env.variable_state.variables.get("SAFETY_LEVEL").cloned();
            let level = crate::safety::SafetyLevel::from_env_value(inherited);
            *env.policy_state.safety_level.write() = level;
            env.variable_state
                .variables
                .insert("SAFETY_LEVEL".to_string(), level.as_str().to_string());
            if !had_inherited {
                env.variable_state.exported_vars.remove("SAFETY_LEVEL");
            }

            // Publish the inherited `AI_MESSAGE_LANG`/`AI_CHAT_MODEL` once;
            // after this the variable setters keep the slots in step.
            env.reload_response_language();
            env.reload_chat_model();
            // Resolve the API client from the same inherited environment, so
            // a key present at startup lands in the shared slot the service
            // and the ghost-text backend both read.
            env.reload_ai_client();
        }

        env_arc
    }

    /// Create a child environment that inherits from the parent.
    pub fn extend(parent: Arc<RwLock<Environment>>) -> Arc<RwLock<Self>> {
        let (variable_state, shell_options, invocation) = {
            let parent = parent.read();
            (
                VariableState {
                    alias: parent.variable_state.alias.clone(),
                    abbreviations: parent.variable_state.abbreviations.clone(),
                    command_abbreviations: parent.variable_state.command_abbreviations.clone(),
                    command_ledger_mode: parent.variable_state.command_ledger_mode,
                    paths: parent.variable_state.paths.clone(),
                    variables: parent.variable_state.variables.clone(),
                    exported_vars: parent.variable_state.exported_vars.clone(),
                    direnv_roots: parent.variable_state.direnv_roots.clone(),
                    chpwd_hooks: Vec::new(),
                    z_exclude: parent.variable_state.z_exclude.clone(),
                    keybindings: parent.variable_state.keybindings.clone(),
                },
                // `ShellOptions` is `Copy`: the child gets the parent's
                // values without sharing mutable state.
                parent.shell_options,
                parent.invocation.clone(),
            )
        };
        let (integration_state, policy_state, completion_state) = {
            let parent = parent.read();
            (
                IntegrationState {
                    mcp_servers: parent.integration_state.mcp_servers.clone(),
                    mcp_manager: parent.integration_state.mcp_manager.clone(),
                    response_language: parent.integration_state.response_language.clone(),
                    chat_model: parent.integration_state.chat_model.clone(),
                    ai_client: parent.integration_state.ai_client.clone(),
                    ai_service: parent.integration_state.ai_service.clone(),
                    lifecycle: parent.integration_state.lifecycle.clone(),
                },
                PolicyState {
                    execute_allowlist: parent.policy_state.execute_allowlist.clone(),
                    shell_always_allowlist: parent.policy_state.shell_always_allowlist.clone(),
                    agent_session_allowlist: parent.policy_state.agent_session_allowlist.clone(),
                    safety_level: parent.policy_state.safety_level.clone(),
                    secret_manager: SecretManager::new(),
                },
                CompletionState {
                    input_preferences: parent.completion_state.input_preferences,
                    command_cache: RwLock::new(HashMap::new()),
                    executable_names: Arc::new(RwLock::new(Vec::new())),
                    path_ghost: Arc::new(parking_lot::Mutex::new(path_ghost::PathGhost::default())),
                    path_generation: 0,
                },
            )
        };

        Arc::new(RwLock::new(Environment {
            isolated_projection: false,
            expansion_output: None,
            last_exit_status: 0,
            last_async_pid: None,
            invocation,
            variable_state,
            policy_state,
            integration_state,
            session_output_state: SessionOutputState {
                output_history: OutputHistory::new(),
                command_blocks: CommandBlockHistory::new(),
                verification: Default::default(),
            },
            completion_state,
            // A subshell gets a fresh stack: popping in a subshell must not
            // move the parent shell.
            dir_stack: Vec::new(),
            // A fresh cache: only the interactive session runs the cron
            // runner that keeps this one warm, so a subshell would otherwise
            // show stale numbers instead of simply showing none.
            cron_health: Arc::new(RwLock::new(dsh_types::cron::job::CronHealth::default())),
            startup_mode: false, // Extended environments (subshells) are not in startup mode
            shell_options,
        }))
    }
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::result::Result<(), std::fmt::Error> {
        let execute_allowlist_len = self.policy_state.execute_allowlist.read().len();
        f.debug_struct("Environment")
            .field("alias", &self.variable_state.alias)
            .field("abbreviations", &self.variable_state.abbreviations)
            .field(
                "command_abbreviations",
                &self.variable_state.command_abbreviations,
            )
            .field(
                "command_ledger_mode",
                &self.variable_state.command_ledger_mode,
            )
            .field("direnv_paths", &self.variable_state.direnv_roots)
            .field("paths", &self.variable_state.paths)
            .field("variables_count", &self.variable_state.variables.len())
            .field("exported_vars", &self.variable_state.exported_vars)
            .field("mcp_servers", &self.integration_state.mcp_servers)
            .field("execute_allowlist_len", &execute_allowlist_len)
            .field(
                "input_preferences",
                &self.completion_state.input_preferences,
            )
            .finish()
    }
}

/// User config directories that may hold overrides for an embedded asset
/// directory (`completions`, `output-schemas`), most authoritative first.
///
/// Delegates to `dsh_builtin::config_paths::config_search_paths` (XDG first,
/// honoring `$XDG_CONFIG_HOME`; the platform config dir as a fallback so a
/// macOS user who already has files under `~/Library/Application Support/dogesh`
/// keeps them working) instead of resolving the same order independently -
/// two copies of this fallback/dedup logic previously had to be kept in sync
/// by hand, and had already drifted (this one ignored `$XDG_CONFIG_HOME`
/// entirely; a user with it set had `comp-gen` write completions nowhere
/// this function would ever look).
pub fn user_asset_override_dirs(subdir: &str) -> Vec<PathBuf> {
    dsh_builtin::config_paths::config_search_paths()
        .into_iter()
        .map(|root| root.join(subdir))
        .collect()
}

pub fn get_config_file(name: &str) -> Result<PathBuf> {
    let xdg_dir = xdg::BaseDirectories::with_prefix(APP_NAME);
    xdg_dir.place_config_file(name).context("failed get path")
}

/// Get the path to a data file.
pub fn get_data_file(name: &str) -> Result<PathBuf> {
    #[cfg(test)]
    ensure_test_data_dir();
    let xdg_dir = xdg::BaseDirectories::with_prefix(APP_NAME);
    xdg_dir.place_data_file(name).context("failed get path")
}

/// Get the path to a state file (e.g. logs).
pub fn get_state_file(name: &str) -> Result<PathBuf> {
    #[cfg(test)]
    ensure_test_data_dir();
    let xdg_dir = xdg::BaseDirectories::with_prefix(APP_NAME);
    xdg_dir.place_state_file(name).context("failed get path")
}

#[cfg(test)]
fn ensure_test_data_dir() {
    use std::sync::OnceLock;

    if std::env::var_os("XDG_DATA_HOME").is_some() {
        return;
    }

    static TEST_DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = TEST_DATA_DIR.get_or_init(|| {
        let base = std::env::temp_dir().join(format!("dsh-test-data-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&base);
        base
    });

    unsafe {
        std::env::set_var("XDG_DATA_HOME", dir);
    }
}

/// Collect executable names from the given PATH directories.
/// This is a standalone function to allow calling from a background thread.
pub fn collect_executables(paths: &[String]) -> Vec<String> {
    scan_executables(paths, false).unwrap_or_default()
}
pub(crate) fn collect_executables_from_paths(paths: &[std::path::PathBuf]) -> Vec<String> {
    scan_executables(paths, false).unwrap_or_default()
}
pub(crate) fn collect_executables_checked(paths: &[String]) -> Result<Vec<String>> {
    executable_scan::scan(paths).map_err(Into::into)
}

/// The interactive cache keeps soft/partial candidates, but diagnostics must
/// distinguish a successful empty walk from a walk with filesystem errors.
/// Both fields come from one enumeration using the existing scanner policy.
pub(crate) struct ExecutableScanOutcome {
    pub(crate) names: Vec<String>,
    pub(crate) complete: bool,
}
pub(crate) fn collect_executables_from_paths_with_status(
    paths: &[std::path::PathBuf],
) -> ExecutableScanOutcome {
    match scan_executables(paths, true) {
        Ok(names) => ExecutableScanOutcome {
            names,
            complete: true,
        },
        Err(failure) => ExecutableScanOutcome {
            names: failure.names,
            complete: false,
        },
    }
}
#[derive(Debug)]
struct ExecutableScanFailure {
    names: Vec<String>,
    error: std::io::Error,
}
impl std::fmt::Display for ExecutableScanFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for ExecutableScanFailure {}
fn scan_part<T>(
    result: std::io::Result<T>,
    strict: bool,
    failure: &mut Option<std::io::Error>,
) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) => {
            if strict
                && failure.is_none()
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                )
            {
                *failure = Some(error);
            }
            None
        }
    }
}
fn scan_executables(
    paths: &[impl AsRef<std::path::Path>],
    strict: bool,
) -> std::result::Result<Vec<String>, ExecutableScanFailure> {
    use std::os::unix::fs::PermissionsExt;
    let mut names = HashSet::new();
    let mut failure = None;
    for path in paths {
        let Some(entries) = scan_part(std::fs::read_dir(path), strict, &mut failure) else {
            continue;
        };
        for entry in entries {
            let Some(entry) = scan_part(entry, strict, &mut failure) else {
                continue;
            };
            let Some(ft) = scan_part(entry.file_type(), strict, &mut failure) else {
                continue;
            };
            if !(ft.is_file() || ft.is_symlink()) {
                continue;
            }
            let metadata = if ft.is_symlink() {
                // Unix symlink mode bits say nothing about the target.
                std::fs::metadata(entry.path())
            } else {
                entry.metadata()
            };
            let Some(meta) = scan_part(metadata, strict, &mut failure) else {
                continue;
            };
            if meta.is_file()
                && meta.permissions().mode() & 0o111 != 0
                && let Some(name) = entry.file_name().to_str()
            {
                names.insert(name.to_string());
            }
        }
    }
    let mut sorted: Vec<String> = names.into_iter().collect();
    sorted.sort();
    match failure {
        Some(error) => Err(ExecutableScanFailure {
            names: sorted,
            error,
        }),
        None => Ok(sorted),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PathCacheSignature {
    path: String,
    exists: bool,
    modified_secs: Option<u64>,
    len: u64,
}

const EXECUTABLE_NAMES_CACHE_VERSION: u8 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ExecutableNamesCache {
    version: u8,
    paths: Vec<PathCacheSignature>,
    names: Vec<String>,
}

pub(crate) fn executable_cache_signature(paths: &[String]) -> Vec<PathCacheSignature> {
    paths
        .iter()
        .map(|path| {
            let metadata = std::fs::metadata(path);
            match metadata {
                Ok(metadata) => PathCacheSignature {
                    path: path.clone(),
                    exists: true,
                    modified_secs: metadata
                        .modified()
                        .ok()
                        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                        .map(|duration| duration.as_secs()),
                    len: metadata.len(),
                },
                Err(_) => PathCacheSignature {
                    path: path.clone(),
                    exists: false,
                    modified_secs: None,
                    len: 0,
                },
            }
        })
        .collect()
}

pub fn executable_cache_path() -> Result<PathBuf> {
    get_data_file(EXECUTABLE_CACHE_FILE)
}

pub fn load_cached_executables(paths: &[String]) -> Option<Vec<String>> {
    let path = executable_cache_path().ok()?;
    let contents = std::fs::read_to_string(path).ok()?;
    let cache: ExecutableNamesCache = serde_json::from_str(&contents).ok()?;
    if cache.version == EXECUTABLE_NAMES_CACHE_VERSION
        && cache.paths == executable_cache_signature(paths)
    {
        Some(cache.names)
    } else {
        None
    }
}

pub fn save_cached_executables(paths: &[String], names: &[String]) -> Result<()> {
    save_cached_executables_with_signature(names, &executable_cache_signature(paths))
}

pub(crate) fn save_cached_executables_with_signature(
    names: &[String],
    paths: &[PathCacheSignature],
) -> Result<()> {
    let cache = ExecutableNamesCache {
        version: EXECUTABLE_NAMES_CACHE_VERSION,
        paths: paths.to_vec(),
        names: names.to_vec(),
    };
    let path = executable_cache_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let contents = serde_json::to_string(&cache)?;
    std::fs::write(path, contents)?;
    Ok(())
}

#[cfg(test)]
mod invocation_tests {
    use super::child_snapshot::ChildShellSnapshot;
    use super::*;
    #[test]
    fn invocation_state_inherits_without_export_or_variable_shadowing() {
        let env = Environment::new();
        assert_eq!(env.read().invocation(), &InvocationParameters::default());
        {
            let mut guard = env.write();
            guard.invocation = InvocationParameters {
                interactive: true,
                private: true,
                argv0: "worker".into(),
                positional: vec!["secret".into(), "".into()],
            };
            guard.set_shell_var("1".into(), "shadow".into());
        }
        let expected = env.read().invocation.clone();
        assert_eq!(
            Environment::extend(env.clone()).read().invocation(),
            &expected
        );
        assert_eq!(
            Environment::isolated_expansion(&env.read())
                .read()
                .invocation(),
            &expected
        );
        let snapshot = ChildShellSnapshot::capture(&env.read());
        let child = Environment::new();
        snapshot.apply_to(&mut child.write());
        assert_eq!(child.read().invocation(), &expected);
        assert!(!child.read().child_process_env().contains_key("1"));
    }
}
