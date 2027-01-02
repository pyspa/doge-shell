//! `doctor --json` report assembly: one function per section, mirroring the
//! human-readable `check_*` functions in the sibling section modules.
use crate::ShellProxy;
use crate::project_context;
use crate::task;
use dsh_types::mcp::McpTransport;
use dsh_types::{Context, ExitStatus};
use serde_json::json;
use std::path::Path;

use super::*;
pub(super) fn print_json_report(
    ctx: &Context,
    proxy: &mut dyn ShellProxy,
    current_dir: &Path,
    options: &DoctorOptions,
) -> ExitStatus {
    let section = options.section.as_deref();
    let project = project_context::resolve_project_context(current_dir);
    let details = json_section_details(proxy, current_dir, options);
    let runtimes = project
        .runtimes
        .iter()
        .map(|runtime| {
            json!({
                "name": runtime.name,
                "source": runtime.source,
                "version": runtime.version,
                "path": runtime.path.to_string_lossy()
            })
        })
        .collect::<Vec<_>>();
    let tasks = task::summarize_tasks_in_dir_metadata_only(&project.project_root)
        .map(|summary| {
            json!({
                "count": summary.tasks.len(),
                "deferred_sources": summary.deferred_sources
            })
        })
        .unwrap_or_else(|err| json!({"error": err.to_string()}));
    // json! panics if Path serialization fails. Only convert paths for
    // display, after all filesystem operations have used the original bytes.
    let report = json!({
        "section": section.unwrap_or("all"),
        "cwd": current_dir.to_string_lossy(),
        "project": {
            "root": project.project_root.to_string_lossy(),
            "markers": project.project_markers,
            "runtimes": runtimes,
            "tasks": tasks
        },
        "integrations": {
            "mcp_servers": proxy.list_mcp_servers().len(),
            // Through the same resolver as the `ai` section, which also knows
            // about `OPEN_AI_API_KEY`; the two used to disagree.
            "ai_configured": crate::chatgpt::load_openai_config(proxy).readiness().is_ok()
        },
        "details": details
    });
    match serde_json::to_string(&report) {
        Ok(output) => crate::text::output_status(ctx, "doctor", ctx.write_stdout(&output)),
        Err(err) => {
            let _ = ctx.write_stderr(&format!("doctor: JSON serialization failed: {err}"));
            ExitStatus::ExitedWith(1)
        }
    }
}

pub(super) fn json_section_details(
    proxy: &mut dyn ShellProxy,
    current_dir: &Path,
    options: &DoctorOptions,
) -> serde_json::Value {
    let section = options.section.as_deref();
    match section {
        Some("config") => config::config_details(proxy),
        Some("display") => json!(DisplayReport::inspect(proxy.child_process_environment())),
        Some("ai") => {
            let usage = dsh_openai::usage::session_total();
            let config = crate::chatgpt::load_openai_config(proxy);
            let mut details = json!({
            "configured": config.readiness().is_ok(),
            "provider": config.provider_name(),
            "protocol": config.api_protocol().path(),
            "api": config.api_protocol().name(),
            "billing": config.provider().opencode_billing(),
            "key_reference": config.provider().opencode_key_env(),
            "readiness_error": config.readiness().err().map(|e| e.to_string()),
            "model": config.default_model(),
            "base_url": config.base_url(),
            "message_lang": proxy.get_var("AI_MESSAGE_LANG").unwrap_or_else(|| "default".to_string()),
            "timeout_secs": config.timeout().as_secs(),
            "reasoning_effort": config.reasoning_effort().unwrap_or("default"),
            "reasoning_effort_auto_none_for_tools": config.reasoning_effort().is_none()
                && config.api_protocol() == dsh_openai::ApiProtocol::ChatCompletions
                && dsh_openai::is_openai_reasoning_model(config.default_model()),
            "usage": {
                "requests": usage.requests,
                "prompt_tokens": usage.prompt_tokens,
                "cached_prompt_tokens": usage.cached_prompt_tokens,
                "completion_tokens": usage.completion_tokens
            }
            });
            if options.prompt_size {
                use crate::chatgpt::footprint;
                // Built as the versioned report struct, so the JSON shape
                // cannot drift from the type scripts consume.
                let footprint = serde_json::to_value(&footprint::PromptFootprintReport {
                    version: footprint::FOOTPRINT_REPORT_VERSION,
                    fixed: footprint::fixed_prompt_footprint(proxy),
                    last_request: footprint::last_request(),
                })
                .unwrap_or(json!(null));
                if let Some(object) = details.as_object_mut() {
                    object.insert("prompt_footprint".to_string(), footprint);
                }
            }
            details
        }
        Some("mcp") => {
            let servers = proxy.list_mcp_servers();
            // Same authoritative manager as the text report and the chat
            // runtime: display projections from `MCP_*` variables are not a
            // second source of truth.
            let handle = proxy.agent_mcp_manager();
            let manager = handle.read();
            let status = crate::chatgpt::footprint::mcp_footprint_status_from(proxy, &manager);
            let mode = match status.mode {
                crate::McpToolMode::Eager => "eager",
                crate::McpToolMode::Bridge => "bridge",
            };
            json!({
                "configured": servers.len(),
                "connected": manager.connected_count(),
                "tools": manager.tool_count(),
                "active_tools": status.active_tools,
                "active_schema_bytes": status.active_schema_bytes,
                "discoverable_tools": status.discoverable_tools,
                "discoverable_schema_bytes": status.discoverable_schema_bytes,
                "mode": mode,
                "servers": servers.iter().map(|server| {
                    let transport = match &server.transport {
                        McpTransport::Stdio { .. } => "stdio",
                        McpTransport::Sse { .. } => "sse",
                        McpTransport::Http { .. } => "http",
                    };
                    json!({"label": server.label, "transport": transport})
                }).collect::<Vec<_>>()
            })
        }
        Some("project") => {
            let project = project_context::resolve_project_context(current_dir);
            json!({
                "root": project.project_root.to_string_lossy(),
                "markers": project.project_markers,
                "activations": project.activations.iter().map(|activation| {
                    json!({"kind": activation.kind, "path": activation.path.to_string_lossy()})
                }).collect::<Vec<_>>(),
                "completion": proxy.completion_diagnostics()
            })
        }
        Some("runtime" | "runtimes") => {
            // Same resolver as the text report: both describe the actual
            // shell runtime, never the process-global PATH.
            let snapshot = proxy.command_runtime_snapshot().ok();
            let commands = [
                "mise", "direnv", "rustc", "cargo", "node", "npm", "pnpm", "python3", "uv", "go",
                "just",
            ]
            .into_iter()
            .map(|command| {
                let resolved = snapshot
                    .as_ref()
                    .and_then(|snapshot| resolve_in_path(snapshot, command));
                let version = snapshot
                    .as_ref()
                    .and_then(|snapshot| read_version(snapshot, command));
                json!({
                    "command": command,
                    "path": resolved.as_deref().map(Path::to_string_lossy),
                    "version": version
                })
            })
            .collect::<Vec<_>>();
            json!({"commands": commands})
        }
        Some("performance" | "perf") => json!({
            "history_entries": proxy.command_history_len(),
            "executable_cache_entries": proxy.executable_cache_len(),
            "completion": proxy.completion_diagnostics()
        }),
        Some("safety") => json_safety_details(proxy, current_dir),
        Some("dev" | "validate") => json_dev_details(proxy, current_dir),
        Some("hooks") => json_hooks_details(proxy),
        Some("skills") => {
            let dsh = crate::config_paths::skills_dir();
            let codex = codex_runtime_skills_dir(proxy);
            let project = crate::chatgpt::skills::project_skills_root(current_dir);
            let project_agents = crate::chatgpt::skills::project_agents_skills_root(current_dir);
            let skill_dir = |path: &Path| json!({"path": path.to_string_lossy(), "entries": count_skill_dirs(path)});
            json!({
                "dsh_runtime": skill_dir(&dsh),
                "project_runtime": project.as_deref().map(skill_dir),
                // The interop root feeds the prompt as well; tooling reading
                // only `project_runtime` concluded a checkout shipped none.
                "project_agents_runtime": project_agents.as_deref().map(skill_dir),
                "codex_runtime": codex.as_deref().map(skill_dir)
            })
        }
        Some("setup") => {
            let root = crate::config_paths::config_home();
            json!({"config_root": json!({"path": root.to_string_lossy(), "exists": root.is_dir()})})
        }
        None => json!({
            "kind": "summary",
            "config": config::config_details(proxy),
            "display": DisplayReport::inspect(proxy.child_process_environment()),
        }),
        Some(_) => serde_json::Value::Null,
    }
}

pub(super) fn json_safety_details(
    proxy: &mut dyn ShellProxy,
    current_dir: &Path,
) -> serde_json::Value {
    let allowlist = proxy.list_execute_allowlist();
    let servers = proxy.list_mcp_servers();
    let project = project_context::resolve_project_context(current_dir);
    let envrc = project.project_root.join(".envrc");
    let base_url = proxy.get_var("AI_CHAT_BASE_URL");
    let base_url_safe = base_url.as_deref().is_none_or(is_https_or_local_http_url);
    let envrc_exists = envrc.is_file();
    let envrc_allowed = !envrc_exists || proxy.is_direnv_allowed(&project.project_root);
    json!({
        "execute_allowlist": allowlist.iter().map(|entry| json!({
            "entry": entry,
            "risky": is_risky_execute_allowlist_entry(entry)
        })).collect::<Vec<_>>(),
        "mcp": {
            "configured": servers.len(),
            "sse_servers": servers.iter().filter(|server| matches!(&server.transport, McpTransport::Sse { .. })).count()
        },
        "ai_base_url": {
            "value": base_url,
            "safe": base_url_safe
        },
        "envrc": {
            "path": envrc.to_string_lossy(),
            "exists": envrc_exists,
            "allowed": envrc_allowed
        }
    })
}

pub(super) fn json_dev_details(
    proxy: &mut dyn ShellProxy,
    current_dir: &Path,
) -> serde_json::Value {
    let Some(repo_root) = find_repo_root(current_dir) else {
        return json!({"error": "repo-root-not-found"});
    };
    let snapshot = proxy.command_runtime_snapshot().ok();
    let Some(snapshot) = snapshot.as_ref() else {
        return json!({"repo_root": repo_root.to_string_lossy(), "error": "runtime-snapshot-unavailable"});
    };
    match changed_paths(snapshot, &repo_root) {
        Ok(paths) => json!({
            "repo_root": repo_root.to_string_lossy(),
            "changed_files": paths.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
            "commands": validation_commands_for_paths(&paths),
            "notes": notes_for_paths(&paths)
        }),
        Err(err) => json!({"repo_root": repo_root.to_string_lossy(), "error": err}),
    }
}

pub(super) fn json_hooks_details(proxy: &mut dyn ShellProxy) -> serde_json::Value {
    use crate::chatgpt::hooks::config;

    // The same gates the text report applies. Emitting the hook list while none
    // of them can fire told a script the checks were running.
    if config::nested_in_a_hook() {
        return json!({"config": null, "hooks": [], "disabled_by": config::HOOK_DEPTH_ENV});
    }
    if !config::enabled(proxy) {
        return json!({"config": null, "hooks": [], "disabled_by": config::HOOKS_ENABLED_KEY});
    }

    // Reported as-resolved, and an unparseable value is shown rather than
    // swallowed: it stops the chat, so it has to be visible here.
    let turn_budget = match config::turn_budget_ms(proxy) {
        Ok(value) => json!(value),
        Err(err) => json!(err),
    };
    let path = match config::config_path(proxy) {
        Ok(path) => path,
        Err(error) => return json!({"config": null, "hooks": [], "error": error}),
    };
    let Some(path) = path else {
        return json!({"config": null, "hooks": [], "turn_budget_ms": turn_budget});
    };
    match config::read(&path) {
        Ok(hooks) => {
            // Same logical-PATH authority as the text report and the hook
            // runner's load-time pinning.
            let snapshot = proxy.command_runtime_snapshot().ok();
            json!({
            "config": path.to_string_lossy(),
            "turn_budget_ms": turn_budget,
            "hooks": hooks.all().iter().map(|hook| json!({
                "id": hook.id,
                "events": hook.events.iter().map(|event| event.as_str()).collect::<Vec<_>>(),
                "enabled": hook.enabled,
                "timeout_ms": hook.timeout_ms(),
                "command_found": snapshot.as_ref().is_some_and(|snapshot| program_is_runnable(snapshot, &hook.command[0])),
                "match": {
                    "tools": hook.matcher.as_ref().map(|m| m.tools.clone()).unwrap_or_default(),
                    "programs": hook.matcher.as_ref().map(|m| m.programs.clone()).unwrap_or_default(),
                    "paths": hook.matcher.as_ref().map(|m| m.paths.clone()).unwrap_or_default(),
                    "arguments": hook.matcher.as_ref().map(|m| m.arguments.clone()).unwrap_or_default(),
                },
            })).collect::<Vec<_>>()
            })
        }
        Err(err) => json!({"config": path.to_string_lossy(), "error": err}),
    }
}
