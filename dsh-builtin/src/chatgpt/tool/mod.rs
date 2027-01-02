//! Chat tool dispatch, result limits and outcome classification.
use parking_lot::RwLock;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::hooks::{self, HookContext};
use super::mcp::McpManager;
use crate::ShellProxy;
use crate::agent::ToolOutcome;
use crate::safety_policy::{self, SafetyLevel};
use crate::shell_capabilities::{AgentCommandVerdict, ApprovalDecision, ChatToolHost};

pub(crate) mod cron;
mod edit;
mod environment;
pub(crate) mod execute;
mod gitignore;
mod jobs;
mod ls;
pub(crate) mod mcp_bridge;
pub(crate) mod mcp_groups;
pub(crate) mod observation;
mod paths;
mod read;
mod replace;
mod safety_gates;
mod search;
mod shell_context;
mod shell_history;
pub(crate) mod skill;
pub(crate) mod tool_search;

#[cfg(test)]
pub(crate) use paths::is_path_within_tool_roots;
pub(crate) use paths::{
    canonicalize_or_normalize, expand_tool_path, normalize_path, resolve_tool_path,
    resolve_with_existing_ancestor, workspace_root,
};
pub(crate) use safety_gates::{
    agent_write_granted, confirm_agent_action, confirm_agent_action_with_preview,
    confirm_sensitive_access, reject_broken_skill_md, reject_gitignored_path,
    reject_gitignored_read_path, reject_skill_path_while_staging_always, sensitive_path_reason,
    write_approval_key,
};

/// Global backstop for the size of a single tool result. Individual tools apply
/// their own tighter limits first so that the important part of their output
/// survives this cut.
///
/// Shared with the shell-side loop, which used half this and so fed the same
/// tool a different amount of room depending on the entry point.
pub(crate) const MAX_OUTPUT_LENGTH: usize = dsh_openai::turn::limits::MAX_TOOL_OUTPUT_CHARS;

#[derive(Debug)]
pub struct ToolExecution {
    pub content: String,
    pub outcome: ToolOutcome,
}

#[derive(Debug)]
pub struct ToolCallError {
    message: String,
    pub outcome: ToolOutcome,
}

impl From<String> for ToolCallError {
    fn from(message: String) -> Self {
        Self {
            message,
            outcome: ToolOutcome::Failure,
        }
    }
}

impl From<&str> for ToolCallError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl From<super::mcp::McpCallError> for ToolCallError {
    fn from(error: super::mcp::McpCallError) -> Self {
        let outcome = if error.outcome_unknown() {
            ToolOutcome::OutcomeUnknown
        } else {
            ToolOutcome::Failure
        };
        Self {
            message: error.to_string(),
            outcome,
        }
    }
}

impl std::fmt::Display for ToolCallError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub fn build_tools() -> Vec<Value> {
    vec![
        cron::definition(),
        edit::definition(),
        execute::definition(),
        ls::definition(),
        read::definition(),
        replace::definition(),
        search::definition(),
        shell_context::definition(),
        shell_history::definition(),
        skill::definition(),
        // Appended, never reordered: a stable unconditional surface keeps the
        // provider prefix cache stable. Small fixed schema cost for large
        // repeated historical-result savings.
        observation::definition(),
    ]
}

/// MCP group meta tools, gated on a non-empty manager by the caller: with no
/// MCP servers there is nothing to discover or activate, so these must not
/// tax every request the way the unconditional builtins above do.
pub(crate) fn mcp_group_definitions() -> Vec<Value> {
    mcp_groups::definitions()
}

/// What one turn may offer beyond the unconditional builtins: the discovery
/// meta tools wherever MCP servers exist, plus, for interactive turns, the
/// schemas of the currently active groups only. Interactive turns also carry
/// `tool_search` for per-tool discovery without activating a whole group;
/// agent tasks carry their own copy through `agent_definitions`.
///
/// Lazy loading lives here, not in the chat loop: inactive groups contribute
/// zero definitions, and `mcp_load_group` flips the toggle inside
/// `McpManager` immediately, so rebuilding this list from current exposure
/// before every request is what carries a newly loaded group into the next
/// iteration of the same turn. The loop itself never interprets
/// `mcp_load_group` arguments; it only re-reads this function.
pub(crate) fn mcp_turn_definitions(mcp: &McpManager, interactive: bool) -> Vec<Value> {
    if mcp.is_empty() {
        return Vec::new();
    }
    let mut tools = mcp_group_definitions();
    if interactive {
        tools.push(tool_search::definition());
        // Active groups only: never the full registry. With every group
        // inactive this is just the meta tools above plus `tool_search`.
        let active = mcp.active_tool_definitions();
        if tracing::enabled!(tracing::Level::DEBUG) {
            let schema_chars: usize = serde_json::to_string(&active)
                .map(|text| text.len())
                .unwrap_or(0);
            tracing::debug!(
                active_tools = active.len(),
                schema_chars,
                "mcp interactive turn definitions"
            );
        }
        tools.extend(active);
    }
    tools
}

pub fn execute_tool_call(
    tool_call: &Value,
    mcp: &Arc<RwLock<McpManager>>,
    hooks: &HookContext,
    proxy: &mut dyn ChatToolHost,
    observations: &super::observation::ObservationStore,
) -> Result<ToolExecution, ToolCallError> {
    let function = tool_call
        .get("function")
        .ok_or_else(|| "chat: tool call missing function".to_string())?;

    let name = function
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "chat: tool call missing function name".to_string())?;

    let arguments = function
        .get("arguments")
        .and_then(|v| v.as_str())
        .unwrap_or_default();

    // A worker forwards before hooks, logs, or MCP lookups. A supervisor
    // host may dispatch only the exact operation admitted by its context.
    let background = proxy.background_task_context();
    if let Some(context) = &background {
        if let Some(result) = context.remote_tool(name, arguments) {
            let content = truncate_output(name, result?);
            let outcome = if result_failed(&content) {
                ToolOutcome::Failure
            } else {
                ToolOutcome::Success
            };
            return Ok(ToolExecution { content, outcome });
        }
        if !context.permits_tool(name, arguments) {
            return Err("background tool operation was not admitted by the supervisor".into());
        }
    }

    // Background diagnostics belong to task output, never the live REPL.
    if background.is_none() {
        let logged_arguments = redact_tool_arguments(arguments);
        eprintln!(
            "\x1b[36m🔧 [Tool] {} ({})\x1b[0m",
            name,
            truncate_args(&logged_arguments)
        );
    }

    // Take the lock for each short call rather than holding it across the
    // confirmation prompt: the user can sit on that question for a long time,
    // and `mcp connect` in another turn needs the write lock.
    let is_mcp_tool = mcp.read().has_tool_binding(name);

    // One seam for builtin, MCP and task tools alike. Putting this in each tool
    // instead would mean the next tool someone adds quietly has no hooks.
    //
    // Hooks run before the safety policy: a hook that refuses saves the user a
    // question, and a hook that says nothing changes nothing about what the
    // guard does next.
    let tool_call_id = tool_call.get("id").and_then(Value::as_str);
    let kind = tool_kind(name, is_mcp_tool);
    let pre = hooks.fire(
        hooks::HookEvent::PreToolUse,
        hooks::HookSubject::tool(name, arguments),
        || hooks::tool_detail(name, tool_call_id, kind, arguments),
        &|| proxy.is_canceled(),
    );
    if let Some((hook, reason)) = pre.denied() {
        return Ok(ToolExecution {
            content: format!("Blocked by hook `{hook}`: {reason}"),
            outcome: ToolOutcome::Failure,
        });
    }
    if let Some((hook, reason)) = pre.asked()
        && !confirm_agent_action(
            proxy,
            &hooks::approval_key(hook, name),
            &format!("hook `{hook}` flagged `{name}`: {reason}"),
        )?
    {
        return Ok(ToolExecution {
            content: format!("Blocked by hook `{hook}`: {reason}"),
            outcome: ToolOutcome::Failure,
        });
    }

    // After the hook and after any approval: this is how long the tool took,
    // not how long someone took to answer a question about it.
    let started = std::time::Instant::now();
    let dispatched = dispatch_tool(name, arguments, is_mcp_tool, mcp, proxy, observations);
    let elapsed = started.elapsed();

    let failed = dispatched.is_err();
    let raw = match &dispatched {
        Ok(result) => result.clone(),
        Err(err) => err.message.clone(),
    };

    // The merge in `run_tool_calls` parses this JSON to load schemas, so
    // truncating it here would break same-turn loading of discovered tools.
    // `tool_describe` joins the exemption only because it enforces its own
    // whole-schema byte budget (`mcp_bridge`): its output is always complete
    // JSON by construction, never middle-truncated.
    let mut content = if (name == "tool_search" || name == mcp_bridge::DESCRIBE_NAME) && !failed {
        raw
    } else {
        truncate_output(name, raw)
    };
    let mut outcome = match &dispatched {
        Ok(_) => {
            if result_failed(&content) {
                ToolOutcome::Failure
            } else {
                ToolOutcome::Success
            }
        }
        Err(err) => err.outcome,
    };

    // A hook may add text to what the model reads before the result, so a
    // policy reminder arrives with the thing it is about.
    if let Some(note) = pre.context_note() {
        content = format!("{note}\n\n{content}");
    }

    // Fired for a failed call too. An audit hook that pairs pre with post was
    // otherwise left with an unmatched open event for exactly the calls it most
    // wants to see.
    let post = hooks.fire(
        hooks::HookEvent::PostToolUse,
        hooks::HookSubject::tool(name, arguments),
        || {
            post_tool_detail(
                name,
                tool_call_id,
                kind,
                arguments,
                &content,
                outcome,
                elapsed,
            )
        },
        &|| proxy.is_canceled(),
    );
    // The tool has already run: a `deny` here cannot undo it, but it can stop
    // the model from reading the result as a success.
    if let Some((hook, reason)) = post.denied() {
        content = format!("Rejected by hook `{hook}` after the tool ran: {reason}\n{content}");
        outcome = ToolOutcome::Failure;
    }
    if let Some(note) = post.context_note() {
        content.push_str("\n\n");
        content.push_str(&note);
    }

    if failed {
        return Err(ToolCallError {
            message: content,
            outcome,
        });
    }

    Ok(ToolExecution { content, outcome })
}

/// Run the tool itself. Everything around it - hooks, truncation, outcome - is
/// the caller's, so both the success and the failure path get all of it.
fn dispatch_tool(
    name: &str,
    arguments: &str,
    is_mcp_tool: bool,
    mcp: &Arc<RwLock<McpManager>>,
    proxy: &mut dyn ChatToolHost,
    observations: &super::observation::ObservationStore,
) -> Result<String, ToolCallError> {
    // The job tools work under either entry point: a task polls its own
    // runtime, an interactive turn polls the process-wide registry. `tool_search`
    // is discovery only - it ranks over current MCP bindings and never records
    // against a task - so it also runs without a runtime. Everything else here
    // needs a task - `task_verify` records against its criteria and
    // `mcp_task_*` against its event log.
    let result = if matches!(name, "job_status" | "job_output" | "job_cancel") {
        let args: Value = serde_json::from_str(arguments).map_err(|e| e.to_string())?;
        jobs::dispatch(name, &args, proxy)?
    } else if name == "tool_search" {
        mcp.write()
            .refresh_tools_if_expired(&|| super::task_cancelled(proxy))?;
        tool_search::run(&mcp.read(), arguments)?
    } else if name == mcp_bridge::DESCRIBE_NAME {
        mcp.write()
            .refresh_tools_if_expired(&|| super::task_cancelled(proxy))?;
        mcp_bridge::run_describe(&mcp.read(), arguments)?
    } else if name == mcp_bridge::CALL_NAME {
        // `tool_call` never dispatches directly: `run_tool_calls` unwraps the
        // wrapper into its logical MCP call before `execute_tool_call`, so
        // hooks, authorization, SafetyGuard, approvals, and the task ledger
        // see the underlying `mcp__*` function. Reaching here means the
        // wrapper bypassed that normalization (an eager turn has no bridge),
        // and executing it as itself would hide the real operation.
        return Err(
            "`tool_call` is bridge transport, not a callable tool here. Call the MCP tool directly."
                .into(),
        );
    } else if matches!(
        name,
        "task_plan" | "task_verify" | "mcp_task_status" | "mcp_task_cancel"
    ) {
        let runtime = proxy.agent_runtime().ok_or("tool requires an agent task")?;
        let args: Value = serde_json::from_str(arguments).map_err(|e| e.to_string())?;
        match name {
            "mcp_task_status" | "mcp_task_cancel" => {
                let server = args["server"].as_str().ok_or("server required")?;
                let id = args["task_id"].as_str().ok_or("task_id required")?;
                let events = {
                    let runtime = runtime.lock();
                    runtime
                        .store
                        .events(&runtime.task.id)
                        .map_err(|e| e.to_string())?
                };
                if !crate::agent::has_remote_task(&events, server, id) {
                    return Err("task handle was not created by this agent task".into());
                }
                let kind = if name == "mcp_task_status" {
                    "task_get"
                } else {
                    "task_cancel"
                };
                let result = mcp.read().task_operation(
                    server,
                    kind,
                    serde_json::json!({"taskId":id}),
                    &|| super::task_cancelled(proxy),
                )?;
                if result["status"] == "input_required" {
                    let mut runtime = runtime.lock();
                    runtime.task.status = dsh_types::agent::TaskStatus::InputRequired;
                    runtime.task.stop_reason = Some(
                        "MCP task needs user input; inspect agent show and use agent respond"
                            .into(),
                    );
                    runtime.save(None).map_err(|e| e.to_string())?;
                }
                result.to_string()
            }
            _ => crate::agent::task_tool(&mut runtime.lock(), name, &args)
                .map_err(|e| e.to_string())?,
        }
    } else if is_mcp_tool {
        if !authorize_mcp_tool(name, arguments, proxy)? {
            // A cancellation is a result, not a dispatch error: `result_failed`
            // recognises the wording and the caller reports it as a failure.
            return Ok("MCP tool execution cancelled by user.".to_string());
        }

        mcp.read().execute_tool_cancellable(
            name,
            arguments,
            &|| super::task_cancelled(proxy),
            proxy.agent_runtime().is_some(),
        )?
    } else {
        match name {
            cron::NAME => cron::run(arguments, proxy)?,
            edit::NAME => edit::run(arguments, proxy)?,
            execute::NAME => execute::run(arguments, proxy)?,
            ls::NAME => ls::run(arguments, proxy)?,
            mcp_groups::LIST_NAME => mcp_groups::run_list(&mcp.read()),
            mcp_groups::LOAD_NAME => mcp_groups::run_load(&mcp.read(), arguments)?,
            observation::NAME => observation::run(arguments, proxy, observations)?,
            read::NAME => read::run(arguments, proxy)?,
            replace::NAME => replace::run(arguments, proxy)?,
            search::NAME => search::run(arguments, proxy)?,
            shell_context::NAME => shell_context::run(arguments, proxy)?,
            shell_history::NAME => shell_history::run(arguments, proxy)?,
            skill::NAME => skill::run(arguments, proxy)?,
            other => return Err(format!("chat: unsupported tool `{other}`").into()),
        }
    };

    Ok(result)
}

/// Which family a tool belongs to, for a hook that wants to treat them
/// differently without pattern-matching on names.
fn tool_kind(name: &str, is_mcp_tool: bool) -> &'static str {
    if is_agent_task_tool(name) {
        "agent"
    } else if is_mcp_tool {
        "mcp"
    } else {
        "builtin"
    }
}

fn is_agent_task_tool(name: &str) -> bool {
    // `tool_search` stays in this family for hook compatibility even though
    // interactive turns can now call it too: reclassifying its `kind` would
    // silently change existing hook matching, so that redesign stays out of
    // scope.
    matches!(
        name,
        "task_plan"
            | "task_verify"
            | "job_status"
            | "job_output"
            | "job_cancel"
            | "tool_search"
            | "mcp_task_status"
            | "mcp_task_cancel"
    )
}

fn post_tool_detail(
    name: &str,
    tool_call_id: Option<&str>,
    kind: &str,
    arguments: &str,
    content: &str,
    outcome: ToolOutcome,
    elapsed: std::time::Duration,
) -> Value {
    let mut detail = hooks::tool_detail(name, tool_call_id, kind, arguments);
    // What the model is about to read, masked the same way: a hook watching for
    // a leak should see what would have leaked, not the pre-truncation text.
    let redacted = hooks::redact(content);
    let truncated = redacted.len() > HOOK_RESULT_LIMIT;
    let result = if truncated {
        dsh_openai::turn::truncate_middle(&redacted, HOOK_RESULT_LIMIT)
    } else {
        redacted
    };

    if let Value::Object(fields) = &mut detail {
        fields.insert("result".to_string(), Value::String(result));
        fields.insert("result_truncated".to_string(), Value::Bool(truncated));
        fields.insert(
            "outcome".to_string(),
            Value::String(
                match outcome {
                    ToolOutcome::Success => "success",
                    ToolOutcome::Failure => "failure",
                    ToolOutcome::OutcomeUnknown => "outcome_unknown",
                }
                .to_string(),
            ),
        );
        fields.insert(
            "duration_ms".to_string(),
            Value::from(elapsed.as_millis() as u64),
        );
    }

    detail
}

/// Ceiling on the tool result handed to a hook.
const HOOK_RESULT_LIMIT: usize = 64 * 1024;

/// Put an MCP call through the shell's own safety policy.
///
/// This used to prompt unconditionally, which meant `loose` still asked about a
/// read-only tool and "always" was unreachable - the opposite of what the same
/// call got through the shell-side AI service.
fn authorize_mcp_tool(
    name: &str,
    arguments: &str,
    proxy: &mut dyn ChatToolHost,
) -> Result<bool, String> {
    match proxy.evaluate_agent_tool(name, arguments) {
        AgentCommandVerdict::Allowed => Ok(true),
        AgentCommandVerdict::Denied(reason) => {
            Err(format!("chat: MCP tool `{name}` refused: {reason}"))
        }
        AgentCommandVerdict::Confirm(reason) => {
            let message = format!("AI wants to call MCP tool: `{name}` ({reason})");
            match proxy
                .request_agent_approval(&message)
                .map_err(|err: anyhow::Error| err.to_string())?
            {
                ApprovalDecision::Allow => Ok(true),
                ApprovalDecision::AllowAlways => {
                    let entry = proxy.agent_tool_approval_entry(name, arguments);
                    proxy.remember_agent_approval(&entry);
                    Ok(true)
                }
                ApprovalDecision::Deny => {
                    // Under an agent task this only denies (never prompts):
                    // record the exact grant entry so a stuck task can name
                    // its `agent resume --allow-mcp` fix, and report the
                    // refusal as a tool result the turn works around.
                    if let Some(runtime) = proxy.agent_runtime() {
                        runtime.lock().note_denial(&message);
                    }
                    Ok(false)
                }
            }
        }
    }
}

fn truncate_args(args: &str) -> String {
    const MAX_ARGS_LEN: usize = 80;
    if args.len() > MAX_ARGS_LEN {
        let end = args.floor_char_boundary(MAX_ARGS_LEN);
        format!("{}...", &args[..end])
    } else {
        args.to_string()
    }
}

pub(crate) fn redact_tool_arguments(args: &str) -> String {
    safety_policy::redact_sensitive_text(args)
}

/// Fields `truncate_output`'s final fallback keeps whole (up to
/// `MAX_PRESERVED_FIELD_CHARS` each) instead of dropping along with the rest
/// of a too-big result: kept in sync with what `result_failed` (below) reads
/// plus the job handle a caller polls with.
const PRESERVED_STATUS_FIELDS: &[&str] = &["exit_code", "status", "job_id"];
/// These fields are meant to be short (an exit code, an enum-like status, a
/// UUID-shaped handle); this bounds them defensively so a malformed value
/// cannot reopen the "result no longer fits" problem the fallback exists to
/// solve.
const MAX_PRESERVED_FIELD_CHARS: usize = 256;
/// However little room the preserved fields leave, the preview must still say
/// something.
const MIN_PREVIEW_CHARS: usize = 64;

fn truncate_output(name: &str, output: String) -> String {
    if output.len() <= MAX_OUTPUT_LENGTH {
        return output;
    }
    if let Ok(mut value) = serde_json::from_str::<Value>(&output) {
        // Preserve handles and status fields; cutting serialized JSON makes
        // successful long-running commands impossible to poll reliably.
        fn trim(value: &mut Value, shortened: &mut bool) {
            match value {
                Value::String(text) if text.len() > 2048 => {
                    *text = dsh_openai::turn::truncate_middle(text, 2048);
                    *shortened = true;
                }
                Value::Object(values) => values.values_mut().for_each(|v| trim(v, shortened)),
                Value::Array(values) => values.iter_mut().for_each(|v| trim(v, shortened)),
                _ => {}
            }
        }
        let job = matches!(name, "execute" | "job_status" | "job_output" | "job_cancel")
            && value["job_id"].is_string();
        let mut shortened = false;
        trim(&mut value, &mut shortened);
        if job && shortened {
            value["output_truncated"] = Value::Bool(true);
        }
        let rendered = value.to_string();
        if rendered.len() <= MAX_OUTPUT_LENGTH {
            return rendered;
        }
        // The trimmed value is still too big to fit; fall back to a preview.
        // `PRESERVED_STATUS_FIELDS` decide whether `result_failed` sees a
        // failure and whether a job can still be polled, so they are carried
        // over rather than dropped with the rest of the body - losing them
        // here made a failed command that produced a huge log look like a
        // Success to the model.
        let mut fallback = serde_json::json!({ "output_truncated": true });
        if let (Value::Object(source), Value::Object(target)) = (&value, &mut fallback) {
            for key in PRESERVED_STATUS_FIELDS {
                if let Some(field) = source.get(*key) {
                    // These are meant to be a short exit code, an enum-like
                    // status, or a UUID-shaped job handle - never free text.
                    // Cap defensively anyway so a malformed or hostile tool
                    // response cannot smuggle enough text through them to
                    // push the whole fallback back over MAX_OUTPUT_LENGTH,
                    // which is the exact problem this function exists to
                    // prevent.
                    let capped = match field {
                        Value::String(text) if text.len() > MAX_PRESERVED_FIELD_CHARS => {
                            Value::String(dsh_openai::turn::truncate_middle(
                                text,
                                MAX_PRESERVED_FIELD_CHARS,
                            ))
                        }
                        Value::Object(_) | Value::Array(_) if job => continue,
                        other => other.clone(),
                    };
                    target.insert((*key).to_string(), capped);
                }
            }
        }
        if job {
            // A poller still needs the original cursors and EOF even if
            // only a preview of the requested window fits.
            for stream in ["stdout", "stderr"] {
                for field in [
                    "bytes",
                    "start_offset",
                    "next_offset",
                    "truncated",
                    "complete",
                ] {
                    let key = format!("{stream}_{field}");
                    let scalar = &value[&key];
                    if scalar.is_boolean() || scalar.is_u64() {
                        fallback[key] = scalar.clone();
                    }
                }
            }
            if shortened {
                // Compute each preview from the original stream so its
                // omission count doesn't measure an earlier trim marker.
                value = serde_json::from_str(&output).expect("already parsed tool result");
            }
        }
        // Give the preview whatever room is left after the fields above, so
        // the total stays bounded near MAX_OUTPUT_LENGTH instead of the two
        // budgets being sized independently and simply added together.
        let scaffold_len = fallback.to_string().len();
        let mut preview_budget = (MAX_OUTPUT_LENGTH / 2)
            .min(MAX_OUTPUT_LENGTH.saturating_sub(scaffold_len))
            .max(MIN_PREVIEW_CHARS);
        // The end of serialized JSON can be all stdout, hiding the last
        // stderr line. Give each nonempty job stream its own head and tail.
        let streams: Vec<_> = ["stdout", "stderr", "error"]
            .into_iter()
            .filter_map(|key| Some((key, value[key].as_str()?)))
            .filter(|(_, text)| job && !text.is_empty())
            .collect();
        while preview_budget >= MIN_PREVIEW_CHARS {
            let preview = if streams.is_empty() {
                dsh_openai::turn::truncate_middle(&output, preview_budget)
            } else {
                let budget = preview_budget / streams.len();
                streams
                    .iter()
                    .map(|(key, text)| {
                        format!("{key}: {}", dsh_openai::turn::truncate_middle(text, budget))
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            fallback["preview"] = Value::String(preview);
            let rendered = fallback.to_string();
            // Escaping control characters can multiply the serialized size.
            if !job || rendered.len() <= MAX_OUTPUT_LENGTH {
                return rendered;
            }
            preview_budget /= 2;
        }
        // Defensive floor if the budget ever shrinks below a usable preview.
        fallback.as_object_mut().unwrap().remove("preview");
        return fallback.to_string();
    }
    dsh_openai::turn::truncate_middle(&output, MAX_OUTPUT_LENGTH)
}

/// The job tools, which both entry points carry.
///
/// `wait_ms` defaults to 0, so a caller that does not ask for it sees exactly
/// the behaviour that existed before: answer now. Asking for it turns a run of
/// polls - one API round trip each - into a single request that waits.
pub(crate) fn job_definitions() -> Vec<Value> {
    use crate::agent::definition;
    ["job_status", "job_output", "job_cancel"]
        .into_iter()
        .map(|name| {
            definition(
                name,
                "Inspect output/status or cancel an existing managed job. Never relaunch it to poll.",
                serde_json::json!({"job_id":{"type":"string"},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":65536},"wait_ms":{"type":"integer","minimum":0,"maximum":60000,"description":"Wait up to this long for the job to finish before answering."}}),
                &["job_id"],
            )
        })
        .collect()
}

pub(crate) fn agent_definitions() -> Vec<Value> {
    let mut tools = vec![tool_search::definition()];
    tools.extend(job_definitions());
    tools.extend(mcp_task_definitions());
    tools
}

/// Agent-turn bridge surface: the fixed `tool_search`/`tool_describe`/
/// `tool_call` trio plus the same job and remote-task tools. No
/// `mcp_list_groups`/`mcp_load_group`, no `mcp__*` schemas.
pub(crate) fn bridge_agent_definitions() -> Vec<Value> {
    let mut tools = mcp_bridge::bridge_definitions();
    tools.extend(job_definitions());
    tools.extend(mcp_task_definitions());
    tools
}

pub(crate) fn mcp_task_definitions() -> Vec<Value> {
    use crate::agent::definition;
    ["mcp_task_status", "mcp_task_cancel"]
        .into_iter()
        .map(|name| definition(name,"Poll or request cancellation of a remote task created by this agent. Cancellation does not guarantee the remote action stopped.",serde_json::json!({"server":{"type":"string"},"task_id":{"type":"string"}}), &["server","task_id"]))
        .collect()
}
/// Reads a subset of `PRESERVED_STATUS_FIELDS` (`exit_code`, `status`); a
/// field this comes to depend on must be added there too, or a truncated
/// result silently loses the one thing this function looks for.
pub(crate) fn result_failed(text: &str) -> bool {
    if text.starts_with("Error:")
        || text.starts_with("The tool reported an error:")
        || text.contains("cancelled by user")
    {
        return true;
    }
    if let Ok(result) = serde_json::from_str::<Value>(text) {
        if let Some(code) = result.get("exit_code")
            && code != &serde_json::json!(0)
            && result["status"] != "running"
        {
            return true;
        }
        if matches!(
            result["status"].as_str(),
            Some("failed" | "timed_out" | "cancelled")
        ) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests;
