//! Syntax-only CLI checks. Never construct a Shell, load aliases or materialize jobs.
use super::{
    ParseContext, Rule, ShellParser, WordPart, build_commands, control, parse_commands_strict,
    parse_word,
};
use crate::parser::check::{SHELL_WHITESPACE, join_continued_lines};
use pest::{Parser, iterators::Pair};

pub(crate) fn check_input(source: &str, single_command: bool) -> Result<(), String> {
    if single_command {
        return check_logical_input(source, 0);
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
        check_logical_input(&pending, line_base)?;
        pending.clear();
        line_base = index + 1;
    }
    check_logical_input(&pending, line_base)
}

fn check_logical_input(source: &str, line_base: usize) -> Result<(), String> {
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
    let pairs = parse_commands_strict(input).map_err(|err| {
        let (offset, hint) = failure_location(input);
        diagnostic(offset, format!("{err}; {hint}"))
    })?;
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

fn failure_location(input: &str) -> (usize, &'static str) {
    if input.contains("<<")
        && let Ok(scan) = ShellParser::parse(Rule::comment_scan, input)
        && let Some(op) = scan.flatten().find(|p| p.as_rule() == Rule::scan_heredoc)
    {
        return (
            op.as_span().start(),
            "use printf with a pipe or redirect a file",
        );
    }
    let parsed = ShellParser::parse(Rule::commands, input);
    if let Some((offset, _)) = control::compatibility_issue(input, parsed.as_ref().ok().cloned()) {
        return (offset, "see help compatibility");
    }
    if let Ok(pairs) = parsed {
        if let Some(keyword) = pairs
            .clone()
            .flatten()
            .find(|p| control::keyword(p).is_some())
        {
            return (
                keyword.as_span().start(),
                "run this script with bash or use dogesh Lisp",
            );
        }
        if let Some(root) = pairs.into_iter().next() {
            let rest = input[root.as_span().end()..].trim_start_matches(SHELL_WHITESPACE);
            return (input.len() - rest.len(), "see help syntax");
        }
    }
    (
        input.len() - input.trim_start_matches(SHELL_WHITESPACE).len(),
        "see help syntax",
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
