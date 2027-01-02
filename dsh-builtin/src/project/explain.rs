//! Explain namespace resolution and prospective activation without probing tools.
use super::*;
use crate::shell_capabilities::CommandMatch;

#[derive(Serialize)]
struct Candidate {
    kind: &'static str,
    path: Option<String>,
}

impl From<CommandMatch> for Candidate {
    fn from(hit: CommandMatch) -> Self {
        // An alias can contain arbitrary arguments, including credentials.
        let (kind, path) = match hit {
            CommandMatch::Alias(_) => ("alias", None),
            CommandMatch::Builtin => ("builtin", None),
            CommandMatch::Lisp => ("exported Lisp function", None),
            CommandMatch::External(path) => ("executable", Some(path)),
        };
        Self { kind, path }
    }
}

fn activation(root: &Path, name: &str, proxy: &dyn ShellProxy) -> Vec<String> {
    let mut notes = Vec::new();
    if root.join(".env").is_file() {
        notes.push(".env may change exported variables".into());
    }
    if root.join(".envrc").is_file() {
        notes.push(
            if proxy.is_direnv_allowed(root) {
                ".envrc allowed; PATH may change"
            } else {
                ".envrc skipped (not allowed)"
            }
            .into(),
        );
    }
    if let Some(venv) = find_project_venv(root) {
        let bin = venv.join("bin");
        if bin.is_dir() {
            let candidate = bin.join(name);
            let effect = if is_executable_file(&candidate) {
                "contains executable"
            } else {
                "no executable"
            };
            notes.push(format!(
                "venv PATH prepend if absent: {} ({effect} for {name})",
                bin.display()
            ));
        } else {
            notes.push("venv sets VIRTUAL_ENV only (missing bin)".into());
        }
    }
    if ["mise.toml", ".mise.toml"]
        .iter()
        .any(|f| root.join(f).is_file())
    {
        notes.push("mise overlay depends on availability and trust (not probed)".into());
    }
    notes
}

pub(super) fn show(ctx: &Context, args: &[String], proxy: &dyn ShellProxy) -> Result<()> {
    let usage = "Usage: pm explain <node|python|python3> [--json]";
    let (name, json) = match args {
        [name] => (name.as_str(), false),
        [name, flag] if flag == "--json" => (name.as_str(), true),
        _ => anyhow::bail!("{usage}"),
    };
    let language = match name {
        "node" => "node",
        "python" | "python3" => "python",
        _ => anyhow::bail!("{usage}"),
    };
    let project = project_context::resolve_project_context(&proxy.get_current_dir()?);
    let root = &project.project_root;
    let requested = project.runtime_request(language);
    let candidates: Vec<Candidate> = proxy
        .command_matches(name, true)
        .into_iter()
        .map(Candidate::from)
        .collect();
    let notes = activation(root, name, proxy);
    if json {
        anyhow::ensure!(
            root.to_str().is_some() && requested.as_ref().is_none_or(|r| r.path.to_str().is_some()),
            "pm explain requires UTF-8 project paths for JSON output"
        );
        let report = serde_json::json!({
            "command":name, "root":root, "actual_version":null,
            "requested":requested.map(|r|serde_json::json!({"path":r.path,"version":r.version,"source":r.source})),
            "candidates":candidates, "activation": notes
        });
        ctx.write_stdout(&report.to_string())?;
        return Ok(());
    }
    let mut lines = vec![format!("{name} in {}", root.display())];
    lines.push(match requested {
        Some(rt) => format!(
            "Requested: {} ({})",
            rt.version.as_deref().unwrap_or("unspecified"),
            rt.path.display()
        ),
        None => "Requested: no project declaration found".into(),
    });
    if candidates.is_empty() {
        lines.push("Selected: not found".into());
    }
    for (i, c) in candidates.iter().enumerate() {
        let rank = if i == 0 { "Selected" } else { "Shadowed" };
        let path = c
            .path
            .as_deref()
            .map(|p| format!(" {p}"))
            .unwrap_or_default();
        lines.push(format!("{rank}: {}{path}", c.kind));
    }
    lines.push("Actual version: unverified (no tool or shim executed)".into());
    if notes.is_empty() {
        lines.push("Activation: no local changes detected".into());
    }
    lines.extend(notes.into_iter().map(|note| format!("Activation: {note}")));
    for line in lines {
        ctx.write_stdout(&line.escape_debug().to_string())?;
    }
    Ok(())
}
