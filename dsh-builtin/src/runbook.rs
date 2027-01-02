//! Markdown runbook rendering for `blocks export`.
//!
//! A runbook is a Markdown file that `notebook-play` can execute step by
//! step: each command is one ```sh fence (notebook-play only runs `bash`,
//! `sh`, or unlabeled fences), output excerpts are blockquotes (never
//! executed, and immune to fence injection), and machine-readable metadata
//! rides in HTML comments that terminal renderers do not show.
//!
//! Everything here is pure so the format is testable without a shell.

use dsh_types::ansi::strip_ansi;
use dsh_types::command_block::{CommandBlock, lisp_replay_command};
use dsh_types::notebook::fence_for;
pub use dsh_types::placeholder::Placeholder;
use std::path::Path;

pub struct RunbookOptions {
    pub title: Option<String>,
    /// Output lines quoted per step before the excerpt is elided.
    pub max_excerpt_lines: usize,
    /// Optional per-step descriptions (same order as the blocks), typically
    /// AI-generated. Missing or short vectors simply leave steps bare.
    pub descriptions: Option<Vec<String>>,
}

impl Default for RunbookOptions {
    fn default() -> Self {
        Self {
            title: None,
            max_excerpt_lines: 10,
            descriptions: None,
        }
    }
}

/// Render blocks (oldest first — a runbook is a procedure, so callers must
/// hand in chronological order) as an executable Markdown runbook.
pub fn render_runbook(blocks: &[CommandBlock], opts: &RunbookOptions) -> Result<String, String> {
    if let Some(block) = blocks.iter().find(|b| {
        b.cwd
            .as_deref()
            .is_some_and(|cwd| cwd.contains(char::REPLACEMENT_CHARACTER))
    }) {
        return Err(format!(
            "cannot export block {}: the recorded directory contains a Unicode replacement character and cannot be identified reliably",
            block.id
        ));
    }
    let mut out = String::new();
    let title = opts.title.as_deref().unwrap_or("Session export");
    out.push_str(&format!("# Runbook: {}\n\n", sanitize_inline(title)));
    out.push_str(&format!(
        "<!-- dsh:runbook v1 exported={} -->\n",
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    ));

    let starting_dir = blocks
        .first()
        .and_then(|block| block.cwd.as_deref())
        .map(Path::new);
    for (step, block) in blocks.iter().enumerate() {
        out.push('\n');
        out.push_str(&format!(
            "## Step {}: {}\n\n",
            step + 1,
            step_heading(&block.command)
        ));
        out.push_str(&format!(
            "<!-- dsh:block id={} exit={} duration_ms={}{} -->\n",
            block.id,
            block.exit_code,
            block.duration_ms,
            block
                .cwd
                .as_deref()
                .map(|cwd| format!(" cwd={}", sanitize_inline(cwd)))
                .unwrap_or_default()
        ));
        if let Some(description) = opts
            .descriptions
            .as_ref()
            .and_then(|descriptions| descriptions.get(step))
            .map(|description| description.trim())
            .filter(|description| !description.is_empty())
        {
            out.push_str("\nDescription: ");
            out.push_str(&sanitize_inline(description));
            out.push('\n');
        }

        out.push('\n');
        let command = replay_script(block, starting_dir);
        let fence = fence_for(&command);
        // The notebook reader removes the one newline before the closing
        // fence. Whitespace in the command itself can belong to a path.
        out.push_str(&format!("{fence}sh\n{command}\n{fence}\n"));

        let excerpt = output_excerpt(block, opts.max_excerpt_lines);
        if !excerpt.is_empty() {
            out.push('\n');
            out.push_str(&excerpt);
        }
    }

    Ok(out)
}

/// Each step starts in the playback directory. Recreate a recorded directory
/// change explicitly in the script the user sees and confirms.
fn replay_script(block: &CommandBlock, starting_dir: Option<&Path>) -> String {
    let command = if block.is_lisp {
        lisp_replay_command(&block.command)
    } else {
        block.command.clone()
    };
    let Some(cwd) = block.cwd.as_deref().map(Path::new) else {
        return command;
    };
    if Some(cwd) == starting_dir || !cwd.is_absolute() {
        return command;
    }
    let target = starting_dir
        .and_then(|base| cwd.strip_prefix(base).ok())
        .map(|relative| Path::new(".").join(relative))
        .unwrap_or_else(|| cwd.to_owned());
    // A directory name can itself contain a runbook placeholder. Break the
    // literal at each opening brace so substitution never rewrites a path.
    let target = target.to_string_lossy();
    // A literal CR followed by LF is normalized by Markdown. Emit CR
    // through printf so even that path survives a render/read round trip.
    let quoted = target
        .split('\r')
        .map(|part| {
            part.split('{')
                .map(shell_words::quote)
                .collect::<Vec<_>>()
                .join("'{'")
        })
        .collect::<Vec<_>>()
        .join("\"$(printf '\\r')\"");
    format!("cd {quoted} || exit 1\n{command}")
}

/// First line of the command, shortened for a heading.
fn step_heading(command: &str) -> String {
    const MAX: usize = 60;
    let first = command.split(['\r', '\n']).next().unwrap_or("").trim();
    if first.chars().count() > MAX {
        first.chars().take(MAX - 1).collect::<String>() + "…"
    } else {
        first.to_string()
    }
}

/// Output excerpt as a blockquote: parsed as Markdown by `notebook-play`, so
/// never executed, and safe even if the output contains ``` fences.
fn output_excerpt(block: &CommandBlock, max_lines: usize) -> String {
    let output = if block.stdout.trim().is_empty() {
        block.stderr.as_str()
    } else {
        block.stdout.as_str()
    };
    // CommonMark treats CR, CRLF, and LF as line endings. Quote each line
    // using the same boundaries the notebook reader will see.
    let cleaned = strip_ansi(output).replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = cleaned.lines().collect();
    if lines.iter().all(|line| line.trim().is_empty()) {
        return String::new();
    }

    let shown = lines.len().min(max_lines);
    let mut excerpt = String::new();
    for line in &lines[..shown] {
        excerpt.push_str("> ");
        excerpt.push_str(line);
        excerpt.push('\n');
    }
    if lines.len() > shown {
        excerpt.push_str(&format!("> … (excerpt, {shown}/{} lines)\n", lines.len()));
    }
    excerpt
}

/// Collapse whitespace runs so user-controlled text cannot break out of a
/// heading or an HTML comment.
fn sanitize_inline(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("-->", "→")
}

/// Unique placeholders in order of first appearance; the first default wins.
///
/// Thin wrapper over the shared scanner so runbook playback and snippet
/// expansion cannot disagree about what a placeholder is.
pub fn parse_placeholders(code: &str) -> Vec<Placeholder> {
    dsh_types::placeholder::unique_placeholders(code)
}

/// Replace markers with `values[name]`, falling back to the marker's default;
/// a name with neither stays verbatim so the gap is visible, as does any
/// `{{...}}` that is not a placeholder.
pub fn substitute_placeholders(
    code: &str,
    values: &std::collections::HashMap<String, String>,
) -> String {
    let mut out = String::with_capacity(code.len());
    let mut copied = 0usize;

    for marker in dsh_types::placeholder::markers(code) {
        out.push_str(&code[copied..marker.start]);
        match values
            .get(marker.name)
            .map(String::as_str)
            .or(marker.default)
        {
            Some(replacement) => out.push_str(replacement),
            None => out.push_str(&code[marker.start..marker.end]),
        }
        copied = marker.end;
    }
    out.push_str(&code[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(id: u64, command: &str, stdout: &str, stderr: &str, exit: i32) -> CommandBlock {
        let mut block = CommandBlock::new(command.into(), Some("/tmp".into()), exit, 5, &[], None);
        block.id = id;
        block.stdout = stdout.to_string();
        block.stderr = stderr.to_string();
        block
    }

    #[test]
    fn renders_commands_in_given_order_with_metadata() {
        let blocks = vec![
            block(1, "cargo build", "Compiling foo\nFinished dev", "", 0),
            block(2, "cargo test", "", "error: oops", 101),
        ];
        let md = render_runbook(&blocks, &RunbookOptions::default()).unwrap();

        assert!(md.starts_with("# Runbook: Session export\n"));
        assert!(md.contains("<!-- dsh:runbook v1 exported="));
        assert!(md.contains("## Step 1: cargo build"));
        assert!(md.contains("<!-- dsh:block id=1 exit=0 duration_ms=5 cwd=/tmp -->"));
        assert!(md.contains("```sh\ncargo build\n```"));
        assert!(md.contains("> Compiling foo\n> Finished dev\n"));
        // stderr is quoted when stdout is empty
        assert!(md.contains("> error: oops\n"));
        let step1 = md.find("## Step 1").unwrap();
        let step2 = md.find("## Step 2").unwrap();
        assert!(step1 < step2);
    }

    #[test]
    fn excerpt_is_truncated_and_annotated() {
        let output = (1..=20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let blocks = vec![block(1, "seq 20", &output, "", 0)];
        let opts = RunbookOptions {
            max_excerpt_lines: 3,
            ..Default::default()
        };
        let md = render_runbook(&blocks, &opts).unwrap();
        assert!(md.contains("> line 1\n> line 2\n> line 3\n> … (excerpt, 3/20 lines)\n"));
        assert!(!md.contains("line 4"));
    }

    #[test]
    fn output_with_fences_stays_quoted_not_executable() {
        let blocks = vec![block(1, "cat doc.md", "```sh\nrm -rf /\n```", "", 0)];
        let md = render_runbook(&blocks, &RunbookOptions::default()).unwrap();
        // The dangerous content only appears behind blockquote markers.
        assert!(md.contains("> ```sh\n> rm -rf /\n> ```\n"));
        assert!(!md.contains("\n```sh\nrm -rf /"));
    }

    #[test]
    fn command_with_backticks_gets_a_longer_fence() {
        let blocks = vec![block(1, "echo ```dangerous```", "", "", 0)];
        let md = render_runbook(&blocks, &RunbookOptions::default()).unwrap();
        assert!(md.contains("````sh\necho ```dangerous```\n````"));
    }

    #[test]
    fn multi_line_command_stays_in_one_fence() {
        let blocks = vec![block(1, "echo one\necho two", "", "", 0)];
        let md = render_runbook(&blocks, &RunbookOptions::default()).unwrap();
        assert!(md.contains("```sh\necho one\necho two\n```"));
    }

    #[test]
    fn ansi_sequences_are_stripped_from_excerpts() {
        let blocks = vec![block(
            1,
            "ls --color",
            "\u{1b}[31mred.txt\u{1b}[0m\r",
            "",
            0,
        )];
        let md = render_runbook(&blocks, &RunbookOptions::default()).unwrap();
        assert!(md.contains("> red.txt\n"));
        assert!(!md.contains('\u{1b}'));
    }

    #[test]
    fn descriptions_are_inserted_per_step() {
        let blocks = vec![
            block(1, "make", "", "", 0),
            block(2, "make test", "", "", 0),
        ];
        let opts = RunbookOptions {
            descriptions: Some(vec!["Build everything.".to_string()]),
            ..Default::default()
        };
        let md = render_runbook(&blocks, &opts).unwrap();
        assert!(md.contains("Build everything.\n\n```sh\nmake\n```"));
        // Second step has no description and still renders.
        assert!(md.contains("## Step 2: make test"));
    }

    #[test]
    fn replay_preserves_trailing_whitespace_in_commands() {
        let commands = [
            "echo saved > note\u{3000}",
            "printf '%s' tail\\ ",
            "printf '%s' tab\\\t",
            "echo first\necho last\n\n",
        ];
        let blocks: Vec<_> = commands
            .iter()
            .enumerate()
            .map(|(i, command)| block(i as u64 + 1, command, "", "", 0))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.md");
        let rendered = render_runbook(&blocks, &RunbookOptions::default()).unwrap();
        std::fs::write(&path, rendered).unwrap();
        let book = dsh_types::notebook::Notebook::load_from_file(&path).unwrap();
        let scripts: Vec<_> = book
            .blocks
            .iter()
            .filter(|block| matches!(block.kind, dsh_types::notebook::BlockKind::Code(_)))
            .map(|block| block.raw_content())
            .collect();
        assert_eq!(scripts, commands);
    }

    #[test]
    fn exported_steps_restore_their_directory_relative_to_the_first_step() {
        let first = block(1, "cd src", "", "", 0);
        let mut second = block(2, "pwd", "", "", 0);
        second.cwd = Some("/tmp/src with spaces".into());
        let md = render_runbook(&[first, second], &RunbookOptions::default()).unwrap();
        assert!(md.contains("cd './src with spaces' || exit 1\npwd\n"));
    }

    #[test]
    fn directory_names_survive_markdown_or_stop_export_when_ambiguous() {
        let first = block(1, "pwd", "", "", 0);
        let mut second = block(2, "test -f marker", "", "", 0);
        second.cwd = Some("/tmp/cr\r\nname".into());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("cr\r\nname");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("marker"), "").unwrap();
        std::fs::create_dir(dir.path().join("cr\nname")).unwrap();
        let path = dir.path().join("book.md");
        let rendered =
            render_runbook(&[first.clone(), second.clone()], &RunbookOptions::default()).unwrap();
        std::fs::write(&path, rendered).unwrap();
        let book = dsh_types::notebook::Notebook::load_from_file(&path).unwrap();
        let code = book
            .blocks
            .iter()
            .rev()
            .find(|block| matches!(block.kind, dsh_types::notebook::BlockKind::Code(_)))
            .unwrap()
            .raw_content();
        assert!(
            std::process::Command::new("/bin/sh")
                .args(["-c", &code])
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success()
        );
        second.cwd = Some("/tmp/\u{fffd}".into());
        assert!(
            render_runbook(&[first, second], &RunbookOptions::default())
                .unwrap_err()
                .contains("block 2")
        );
    }

    #[test]
    fn placeholders_are_parsed_in_order_and_deduplicated() {
        let placeholders =
            parse_placeholders("scp {{src}} {{host:localhost}}:{{dst}} && echo {{src}}");
        assert_eq!(
            placeholders,
            vec![
                Placeholder {
                    name: "src".into(),
                    default: None
                },
                Placeholder {
                    name: "host".into(),
                    default: Some("localhost".into())
                },
                Placeholder {
                    name: "dst".into(),
                    default: None
                },
            ]
        );
        assert!(parse_placeholders("echo {{oops").is_empty());
    }

    #[test]
    fn go_template_syntax_is_not_a_placeholder() {
        // The docker output schema injects exactly this format string, so an
        // exported runbook will contain it.
        for code in [
            "docker ps --format '{{json .}}'",
            "docker inspect --format '{{.State.Status}}' web",
            "helm template --set x={{ .Values.name }}",
            "echo {{}}",
            "echo {{2fast}}",
        ] {
            assert!(
                parse_placeholders(code).is_empty(),
                "{code} should have no placeholders"
            );
            let values = std::collections::HashMap::from([
                ("json .".to_string(), "boom".to_string()),
                (".State.Status".to_string(), "boom".to_string()),
            ]);
            assert_eq!(
                substitute_placeholders(code, &values),
                code,
                "{code} must survive substitution unchanged"
            );
        }
    }

    #[test]
    fn placeholder_substitution_uses_values_then_defaults() {
        let mut values = std::collections::HashMap::new();
        values.insert("src".to_string(), "a.txt".to_string());
        let code = "scp {{src}} {{host:localhost}}:{{dst}}";
        assert_eq!(
            substitute_placeholders(code, &values),
            "scp a.txt localhost:{{dst}}"
        );
        assert_eq!(
            substitute_placeholders("echo {{oops", &values),
            "echo {{oops"
        );
    }

    #[test]
    fn title_and_cwd_cannot_break_the_comment() {
        let mut b = block(1, "ls", "", "", 0);
        b.cwd = Some("/tmp/x --> y".to_string());
        let opts = RunbookOptions {
            title: Some("multi\nline\ntitle".to_string()),
            ..Default::default()
        };
        let md = render_runbook(&[b], &opts).unwrap();
        assert!(md.contains("# Runbook: multi line title"));
        assert!(md.contains("cwd=/tmp/x → y -->"));
    }
}
