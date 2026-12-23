//! The main per-ecosystem task scan (`detect_tasks_in_dir`): package.json (npm/pnpm/yarn/bun), Cargo.toml, Gradle, Makefile, deno.json(c), and Justfile, plus the small parsing/filtering helpers
//! it alone uses.
use super::runtime::{TaskDiscoveryRuntime, is_executable_file};
use super::*;
use std::fs;

pub(super) fn detect_tasks_in_dir(
    current_dir: &Path,
    mode: TaskDetectionMode,
    source_filter: Option<&[&str]>,
    runtime: &TaskDiscoveryRuntime,
) -> Result<TaskDiscoverySummary> {
    let project = project_context::resolve_project_context(current_dir);
    let current_dir = project.project_root.as_path();
    // TaskInfo.cwd is reused as the argument to cd. Replacing invalid bytes
    // with U+FFFD could select an entirely different, existing project.
    let cwd = task_cwd(current_dir)?;
    let project_tasks = if any_source_enabled(source_filter, &["mise", "taskfile", "turbo", "nx"]) {
        discover_provider_tasks(current_dir, runtime, mode, source_filter)?
            .into_iter()
            .filter(|task| source_enabled(source_filter, &task.source))
            .map(|task| TaskInfo::new(task.source, task.name, task.command, cwd))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut tasks = Vec::new();
    let mut deferred_sources = Vec::new();

    tasks.extend(project_tasks);
    if source_enabled(source_filter, "go")
        && let Some(module) = runtime::go_module(current_dir)
    {
        for name in ["test", "vet", "build"] {
            tasks.push(TaskInfo::new(
                "go",
                name,
                format!("go {name} ./..."),
                task_cwd(module)?,
            ));
        }
    }

    // 1. package.json (npm, yarn, pnpm, bun)
    if any_source_enabled(source_filter, &["npm", "pnpm", "yarn", "bun"])
        && let Ok(content) = fs::read_to_string(current_dir.join("package.json"))
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&content)
        && let Some(scripts) = json.get("scripts").and_then(|s| s.as_object())
    {
        let manager = detect_js_manager(current_dir);
        if source_enabled(source_filter, &manager) {
            for name in scripts.keys() {
                let mut task = TaskInfo::new(
                    manager.clone(),
                    name.clone(),
                    format!("{} run {}", manager, shell_quote(name)),
                    cwd,
                );
                task.description = scripts
                    .get(name)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                tasks.push(task);
            }
        }
    }

    // 2. Cargo.toml
    if source_enabled(source_filter, "cargo") && current_dir.join("Cargo.toml").exists() {
        // Standard cargo commands
        for cmd in ["build", "run", "test", "check", "clippy", "fmt", "doc"] {
            tasks.push(TaskInfo::new("cargo", cmd, format!("cargo {cmd}"), cwd));
        }
    }

    // 3. Gradle
    if source_enabled(source_filter, "gradle") && has_gradle_project(current_dir) {
        match mode {
            TaskDetectionMode::Full => {
                // One decision drives both execution and display: an
                // executable wrapper runs as `./gradlew`, otherwise the
                // global `gradle` from the logical PATH runs as `gradle`.
                // A non-executable `gradlew` alone yields no tasks rather
                // than tasks with an unrunnable command prefix.
                let wrapper = current_dir.join("gradlew");
                let (executable, command_name): (Option<PathBuf>, &str) =
                    if is_executable_file(&wrapper) {
                        // Absolute wrapper path; the displayed command stays `./gradlew`.
                        (Some(wrapper), "./gradlew")
                    } else {
                        (runtime.resolve_program("gradle"), "gradle")
                    };
                if let Some(executable) = executable
                    && let Ok(output) = command_output_with_timeout(
                        &executable,
                        &["-q", "tasks", "--all"],
                        current_dir,
                        Duration::from_millis(1500),
                        runtime.child_env(),
                    )
                {
                    let content = String::from_utf8_lossy(&output.stdout);
                    for name in parse_gradle_task_names(&content) {
                        tasks.push(TaskInfo::new(
                            "gradle",
                            name.clone(),
                            format!("{command_name} {name}"),
                            cwd,
                        ));
                    }
                }
            }
            TaskDetectionMode::MetadataOnly => deferred_sources.push("gradle".to_string()),
        }
    }

    // 4. Makefile
    if source_enabled(source_filter, "make")
        && (current_dir.join("Makefile").exists() || current_dir.join("makefile").exists())
    {
        match mode {
            TaskDetectionMode::Full => {
                // Use make -pRrq : to list targets. This can evaluate Makefile constructs,
                // so passive diagnostics must use MetadataOnly mode instead.
                // Resolved through the logical shell PATH, never OS PATH lookup.
                if let Some(executable) = runtime.resolve_program("make")
                    && let Ok(output) = command_output_with_timeout(
                        &executable,
                        &["-pRrq", ":"],
                        current_dir,
                        Duration::from_millis(1500),
                        runtime.child_env(),
                    )
                {
                    let content = String::from_utf8_lossy(&output.stdout);
                    for target in parse_make_target_names(&content) {
                        tasks.push(TaskInfo::new(
                            "make",
                            target.clone(),
                            format!("make {target}"),
                            cwd,
                        ));
                    }
                }
            }
            TaskDetectionMode::MetadataOnly => deferred_sources.push("make".to_string()),
        }
    }

    // 5. deno.json / deno.jsonc
    let deno_json = current_dir.join("deno.json");
    let deno_jsonc = current_dir.join("deno.jsonc");
    let deno_path = if deno_json.exists() {
        Some(deno_json)
    } else if deno_jsonc.exists() {
        Some(deno_jsonc)
    } else {
        None
    };

    if let Some(path) = deno_path
        && source_enabled(source_filter, "deno")
        && let Ok(content) = fs::read_to_string(&path)
        && let Some(clean_content) = normalize_jsonc(&content)
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&clean_content)
        && let Some(task_obj) = json.get("tasks").and_then(|t| t.as_object())
    {
        for (name, _) in task_obj {
            tasks.push(TaskInfo::new(
                "deno",
                name.clone(),
                format!("deno task {name}"),
                cwd,
            ));
        }
    }

    // 6. Justfile
    let justfile_exists = ["Justfile", "justfile", ".justfile"]
        .iter()
        .any(|f| current_dir.join(f).exists());
    if source_enabled(source_filter, "just") && justfile_exists {
        match mode {
            TaskDetectionMode::Full => {
                // Try `just --summary`. Keep this out of passive diagnostics because
                // justfiles may invoke shell during evaluation.
                if let Some(executable) = runtime.resolve_program("just")
                    && let Ok(output) = command_output_with_timeout(
                        &executable,
                        &["--summary"],
                        current_dir,
                        Duration::from_millis(1500),
                        runtime.child_env(),
                    )
                {
                    let text = String::from_utf8_lossy(&output.stdout);
                    for name in text.split_whitespace() {
                        tasks.push(TaskInfo::new("just", name, format!("just {name}"), cwd));
                    }
                }
            }
            TaskDetectionMode::MetadataOnly => deferred_sources.push("just".to_string()),
        }
    }

    Ok(TaskDiscoverySummary {
        tasks: dedup_task_infos(tasks),
        deferred_sources: dedup_strings(deferred_sources),
    })
}

fn task_cwd(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| anyhow::anyhow!("non-UTF-8 task working directory: {path:?}"))
}

pub(super) fn source_enabled(source_filter: Option<&[&str]>, source: &str) -> bool {
    source_filter.is_none_or(|sources| sources.contains(&source))
}
fn any_source_enabled(source_filter: Option<&[&str]>, sources: &[&str]) -> bool {
    source_filter.is_none_or(|filter| sources.iter().any(|source| filter.contains(source)))
}
fn detect_js_manager(path: &Path) -> String {
    if path.join("bun.lockb").exists() {
        "bun".to_string()
    } else if path.join("pnpm-lock.yaml").exists() {
        "pnpm".to_string()
    } else if path.join("yarn.lock").exists() {
        "yarn".to_string()
    } else {
        "npm".to_string()
    }
}
fn has_gradle_project(path: &Path) -> bool {
    [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        "gradle.properties",
        "gradlew",
    ]
    .iter()
    .any(|name| path.join(name).exists())
}
pub(super) fn parse_gradle_task_names(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        let Some((name, _description)) = trimmed.split_once(" - ") else {
            continue;
        };
        let name = name.trim();
        if is_gradle_task_name(name) {
            names.push(name.to_string());
        }
    }
    dedup_strings(names)
}

/// Parse the target names out of `make -pRrq :` database output.
///
/// GNU make prints every rule on one line as `targets: prerequisites`
/// (`::` for double-colon rules), so one line may name several targets and
/// any of them may carry prerequisites. The database also routes through
/// variable assignments (`SHELL := /bin/sh`, `FLAGS ::= -O3`, and
/// `PATH = /bin:/usr/bin` whose value carries the `:` itself) whose text
/// before the first `:` must not become a target, through comment lines
/// (sometimes ending in a colon) and through recipe lines, which carry a
/// tab, a `.RECIPEPREFIX` prefix, or a `@`/`-`/`+` command modifier —
/// none of which can start a rule line. The built-in empty `:` / `::`
/// rules name nothing, and the makefiles themselves only rebuild their
/// own file, so neither belongs in a task list. Names come back
/// deduplicated in rule order.
pub(super) fn parse_make_target_names(content: &str) -> Vec<String> {
    const MAKEFILE_FILE_TARGETS: [&str; 3] = ["Makefile", "makefile", "GNUmakefile"];

    let mut names = Vec::new();
    for line in content.lines() {
        // Recipes carry the tab prefix or — with `.RECIPEPREFIX` — the
        // configured prefix, possibly followed by a `@`/`-`/`+` command
        // modifier; rule lines never start with those characters.
        if line.is_empty() || line.starts_with(['#', '\t', '>', '@', '-', '+']) {
            continue;
        }
        let Some(colon) = line.find(':') else {
            continue;
        };
        let (targets, rest) = line.split_at(colon);
        // `NAME ::= value` and `NAME := value` assignments collapse to `=`
        // after the colons, and `NAME = a:b` value colons (`PATH`) put the
        // `=` before them; rules never do. The built-in `:` / `::` rules
        // have no left side.
        if rest.trim_start_matches(':').trim_start().starts_with('=')
            || targets.contains('=')
            || targets.split_whitespace().next().is_none()
        {
            continue;
        }
        // Unexpanded `$(...)` never shows up in an expanded dump target, so a
        // left side containing `$` is a directive, not a rule.
        if targets.contains('$') {
            continue;
        }
        names.extend(
            targets
                .split_whitespace()
                .filter(|target| !target.starts_with(['.', '#', '%']) && !target.contains('%'))
                .filter(|target| !MAKEFILE_FILE_TARGETS.contains(target))
                .map(str::to_string),
        );
    }
    dedup_strings(names)
}

fn is_gradle_task_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | ':'))
}
/// Convert Deno's JSON with comments and trailing commas to strict JSON.
fn normalize_jsonc(json: &str) -> Option<Vec<u8>> {
    let mut bytes = json.as_bytes().iter().copied().peekable();
    let mut output = Vec::with_capacity(json.len());
    let mut in_string = false;
    let mut last_token = None;
    let mut pending_comma = None;
    while let Some(byte) = bytes.next() {
        if in_string {
            output.push(byte);
            if byte == b'\\' {
                output.push(bytes.next()?);
            } else if byte == b'"' {
                in_string = false;
                last_token = Some(byte);
            }
            continue;
        }

        if byte == b'/' {
            match bytes.peek() {
                Some(b'/') => {
                    for next in bytes.by_ref() {
                        if matches!(next, b'\n' | b'\r') {
                            break;
                        }
                    }
                    output.push(b' ');
                    continue;
                }
                Some(b'*') => {
                    bytes.next();
                    loop {
                        if bytes.next()? == b'*' && bytes.peek() == Some(&b'/') {
                            bytes.next();
                            break;
                        }
                    }
                    output.push(b' ');
                    continue;
                }
                _ => {}
            }
        }

        if !matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            if let Some(index) = pending_comma.take()
                && matches!(byte, b']' | b'}')
            {
                output[index] = b' ';
            }
            if byte == b',' && !matches!(last_token, None | Some(b'[' | b'{' | b':' | b',')) {
                pending_comma = Some(output.len());
            }
            last_token = Some(byte);
        }
        output.push(byte);
        in_string = byte == b'"';
    }
    Some(output)
}
fn dedup_task_infos(tasks: Vec<TaskInfo>) -> Vec<TaskInfo> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for task in tasks {
        let key = (task.source.clone(), task.name.clone(), task.command.clone());
        if seen.insert(key) {
            deduped.push(task);
        }
    }
    deduped
}
fn dedup_strings(values: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for value in values {
        if seen.insert(value.clone()) {
            deduped.push(value);
        }
    }
    deduped
}
