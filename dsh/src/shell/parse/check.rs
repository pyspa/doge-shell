//! Syntax-only CLI checks and paste advice. Never construct a Shell, load aliases or materialize jobs.
use super::{
    ParseContext, Rule, ShellParser, WordPart, build_commands, control, parse_commands_strict,
    parse_word,
};
use crate::parser::check::{SHELL_WHITESPACE, join_continued_lines};
use pest::{Parser, iterators::Pair};

pub(crate) fn check_input(source: &str, single_command: bool) -> Result<(), String> {
    if single_command {
        return check_logical_input(source, 0, Mode::Cli);
    }
    // Match stdin execution: Smart Pipe starts at a logical line boundary,
    // never at a newline in a quoted word or after a trailing operator.
    let mut pending = String::new();
    let mut line_base = 0;
    for (index, line) in source.split_inclusive('\n').enumerate() {
        let content = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        pending.push_str(content);
        if crate::ai_task_input::classify(&pending).is_none()
            && crate::parser::is_incomplete_input(&pending)
        {
            if line.ends_with('\n') {
                pending.push('\n');
            }
            continue;
        }
        check_logical_input(&pending, line_base, Mode::Cli)?;
        pending.clear();
        line_base = index + 1;
    }
    check_logical_input(&pending, line_base, Mode::Cli)
}

#[derive(PartialEq)]
enum Mode {
    Cli,
    Paste,
}

/// Inspect the whole REPL draft once on paste, never on each keystroke.
/// Leave incomplete input and generic parse errors to the normal editor.
pub(crate) fn paste_advice(source: &str) -> Option<String> {
    if let Some(rest) = crate::ai_task_input::chat_prompt(source) {
        return Some(
            if rest.starts_with('&') {
                "!& is the background AI task shortcut. Check the prompt before Enter."
            } else {
                "Leading ! starts chat. Check the prompt before Enter or use || for failure."
            }
            .into(),
        );
    }
    if source.len() > 64 * 1024
        || crate::ai_task_input::output_pipe(source).is_some()
        || crate::parser::is_incomplete_input(source)
    {
        return None;
    }
    let hint = check_logical_input(source, 0, Mode::Paste).err()?;
    let line = hint
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>();
    Some(dsh_types::text::clamp_chars(&line, 200))
}

/// Only accept an entire, top-level argument. Normalize physical continuations
/// as execution does, mapping the sentinel into the joined input.
pub(crate) fn accepts_argument(
    before: &str,
    after: &str,
    aliases: &std::collections::HashSet<String>,
) -> bool {
    use crate::ai_task_input::{TabAction, output_pipe, tab_action};
    let probe = format!("{before}x{after}");
    if output_pipe(&probe).is_some()
        || tab_action(&probe, before.chars().count()) != TabAction::Shell
    {
        return false;
    }
    let joined = join_continued_lines(&probe);
    let prefix = join_continued_lines(before);
    if !joined.starts_with(prefix.as_ref()) {
        return false;
    }
    parse_commands_strict(&joined)
        .ok()
        .and_then(|mut pairs| pairs.next())
        .is_some_and(|root| {
            // Rewriting an alias can introduce a pipe, a redirect or a new
            // command anywhere in the draft. Keep the original syntax intact.
            let rewrites = !aliases.is_empty()
                && root
                    .clone()
                    .into_inner()
                    .flatten()
                    .any(|p| p.as_rule() == Rule::argv0 && aliases.contains(p.as_str()));
            !rewrites && argument_at(root, prefix.len())
        })
}

fn argument_at(pair: Pair<'_, Rule>, byte: usize) -> bool {
    match pair.as_rule() {
        Rule::commands | Rule::and_or_list | Rule::command | Rule::pipe_command => {
            pair.into_inner().any(|p| argument_at(p, byte))
        }
        Rule::simple_command if pair.as_span().start() <= byte && byte < pair.as_span().end() => {
            // nopty and command can consume prefixes. Dynamic words may
            // disappear, so require a literal command before the insertion.
            let ctx = ParseContext::new();
            let mut prefix = Vec::new();
            let mut dynamic = false;
            for part in pair
                .into_inner()
                .filter(|p| matches!(p.as_rule(), Rule::argv0 | Rule::args))
            {
                let args = part.as_rule() == Rule::args;
                for span in part.into_inner().filter(|p| p.as_rule() == Rule::span) {
                    if span.as_span().start() == byte {
                        // Include a following word when resolving prefixes:
                        // e.g. "command --" consumes both words only then.
                        prefix.push("x".into());
                        let index = command_index(&prefix);
                        return args
                            && span.as_str() == "x"
                            && index < prefix.len() - 1
                            && !prefix[index].is_empty();
                    }
                    if !dynamic {
                        match literal_word(span, &ctx) {
                            Some(word) => prefix.push(word),
                            None => dynamic = true,
                        }
                    }
                }
            }
            false
        }
        _ => false,
    }
}

fn check_logical_input(source: &str, line_base: usize, mode: Mode) -> Result<(), String> {
    let joined = join_continued_lines(source);
    let smart_pipe = crate::shell::eval::is_smart_pipe_input(&joined);
    let input = if smart_pipe {
        joined.trim_start_matches(SHELL_WHITESPACE)[1..].trim_start_matches(SHELL_WHITESPACE)
    } else {
        joined.as_ref()
    };
    if input.trim_matches(SHELL_WHITESPACE).is_empty() {
        return Ok(());
    }
    let diagnostic = |offset: usize, message: String| {
        // Reinsert physical continuations before reporting the location.
        let mut position = joined.len() - input.len() + offset;
        if joined.len() != source.len()
            && let Ok(scan) = ShellParser::parse(Rule::comment_scan, source)
        {
            for token in scan
                .flatten()
                .filter(|p| p.as_rule() == Rule::line_continuation)
            {
                if token.as_span().start() > position {
                    break;
                }
                position += token.as_str().len();
            }
        }
        let (line, column) = pest::Position::new(source, position).unwrap().line_col();
        format!("{}:{column}: {message}", line + line_base)
    };
    if let Some(prompt) = crate::ai_task_input::chat_prompt(&joined) {
        let offset = joined.len() - prompt.len() - 1;
        let hint = if prompt.starts_with('&') {
            "!& requires an interactive terminal; see help compatibility"
        } else {
            "leading ! is chat, not negation; use --allow-chat for chat or || for failure"
        };
        return Err(diagnostic(offset, hint.into()));
    }
    let pairs = match parse_commands_strict(input) {
        Ok(pairs) => pairs,
        Err(err) => {
            let (offset, hint, compatibility) = failure_location(input);
            if mode == Mode::Paste && !compatibility {
                return Ok(());
            }
            return Err(diagnostic(offset, format!("{err}; {hint}")));
        }
    };
    let Some(root) = pairs.into_iter().next() else {
        return Ok(());
    };
    for pair in root
        .clone()
        .into_inner()
        .flatten()
        .filter(|p| p.as_rule() == Rule::simple_command)
    {
        if let Some((offset, message)) = check_command(pair) {
            return Err(diagnostic(offset, message));
        }
    }
    if mode == Mode::Paste {
        return Ok(());
    }
    // Build even skipped and nested jobs, as execution planning does.
    let plan = build_commands(&mut ParseContext::new(), root.clone()).map_err(|err| {
        // Only on failure, locate the innermost rejected command.
        let mut offset = 0;
        let mut limit = input.len();
        for pair in root
            .into_inner()
            .flatten()
            .filter(|p| p.as_rule() == Rule::command)
        {
            if pair.as_span().start() >= limit {
                break;
            }
            if super::build_jobs(&mut ParseContext::new(), pair.clone(), &mut Vec::new()).is_err() {
                limit = pair.as_span().end();
                offset = limit - pair.as_str().trim_start_matches(SHELL_WHITESPACE).len();
            }
        }
        diagnostic(offset, format!("{err}; see help syntax"))
    })?;
    // Only the first job receives the synthetic source at execution time.
    if smart_pipe
        && let Some(first) = plan.iter_jobs().next()
        && let [stage] = first.stages.as_slice()
        && stage.group().is_some()
    {
        return Err(diagnostic(
            0,
            "syntax error: a group cannot receive a smart pipe; use a standalone group".into(),
        ));
    }
    Ok(())
}

fn failure_location(input: &str) -> (usize, &'static str, bool) {
    if input.contains("<<")
        && let Ok(scan) = ShellParser::parse(Rule::comment_scan, input)
        && let Some(op) = scan.flatten().find(|p| p.as_rule() == Rule::scan_heredoc)
    {
        return (
            op.as_span().start(),
            "use printf with a pipe or redirect a file",
            true,
        );
    }
    let parsed = ShellParser::parse(Rule::commands, input);
    if let Some((offset, _)) = control::compatibility_issue(input, parsed.as_ref().ok().cloned()) {
        return (offset, "see help compatibility", true);
    }
    if let Ok(pairs) = parsed {
        if let Some((offset, _)) = control::unsupported_header(input, pairs.clone()) {
            return (offset, "run this script with bash or use dogesh Lisp", true);
        }
        if let Some(root) = pairs.into_iter().next() {
            let rest = input[root.as_span().end()..].trim_start_matches(SHELL_WHITESPACE);
            return (input.len() - rest.len(), "see help syntax", false);
        }
    }
    (
        input.len() - input.trim_start_matches(SHELL_WHITESPACE).len(),
        "see help syntax",
        false,
    )
}

fn check_command(pair: Pair<'_, Rule>) -> Option<(usize, String)> {
    let ctx = ParseContext::new();
    let mut args = Vec::new();
    let mut offsets = Vec::new();
    let mut dynamic = false;
    'words: for part in pair
        .into_inner()
        .filter(|p| matches!(p.as_rule(), Rule::argv0 | Rule::args))
    {
        for span in part.into_inner().filter(|p| p.as_rule() == Rule::span) {
            let offset = span.as_span().start();
            // Never infer the contents or field count of dynamic operands.
            let Some(text) = literal_word(span, &ctx) else {
                dynamic = true;
                break 'words;
            };
            args.push(text);
            offsets.push(offset);
        }
    }
    let first = command_index(&args);
    // A known invalid flag stays invalid even with more arguments. The
    // arity of the export setter depends on the number of expanded fields.
    if args.get(first)? == "set"
        && !(dynamic && matches!(args.get(first + 1)?.as_str(), "-x" | "--export"))
        && let Err(message) = dsh_builtin::validate_set_options(&args[first + 1..])
    {
        return Some((
            offsets[first + 1],
            format!("set: {message}; use set -o pipefail for pipeline status"),
        ));
    }
    None
}

pub(super) fn literal_word(span: Pair<'_, Rule>, ctx: &ParseContext) -> Option<String> {
    let word = parse_word(span, ctx).ok()?;
    if word.is_dynamic() {
        return None;
    }
    let mut text = String::new();
    for part in word.parts {
        let WordPart::Literal(literal) = part else {
            return None;
        };
        text.push_str(&literal.text);
    }
    Some(text)
}

pub(super) fn command_index(args: &[String]) -> usize {
    let start = usize::from(args.first().is_some_and(|s| s == "nopty"));
    start + dsh_builtin::command_prefix_len(&args[start..])
}

#[cfg(test)]
mod paste_tests {
    use super::*;

    #[test]
    fn paste_advice_is_specific_to_known_incompatibilities() {
        for (source, hint) in [
            ("[[ -d . ]] && echo ok", "use test"),
            ("echo 你好\ncat <<'E'\ntext\nE", "2:5:"),
            ("cat <<< value", "use printf"),
            ("x=(one two)", "array assignment"),
            ("set -e", "pipefail"),
            ("echo ok && ! false", "negation"),
            ("! test", "chat"),
            ("!& review", "AI task"),
        ] {
            let advice = paste_advice(source).unwrap_or_else(|| panic!("{source}"));
            assert!(advice.contains(hint), "{source}: {advice}");
        }
        for source in [
            "echo ok\npwd",
            "echo '[[ <<' # <<",
            "echo \"foo\n[[ -d . ]]\"",
            "echo '[[ unfinished",
            "echo foo |",
            "echo $((1 << 2))",
            "echo set -e",
            "set -o pipefail",
            "echo $(echo ok)",
            "echo ok |! summarize",
            "echo ok |! explain [[ -d . ]]",
            "echo \\",
        ] {
            assert_eq!(paste_advice(source), None, "{source}");
        }
    }
}
