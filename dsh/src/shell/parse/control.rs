//! Reject unsupported control syntax before aliases or runtime expansion.
//!
//! The editor's tolerant grammar is unchanged. Inspect raw command-word spans
//! rather than decoded argv: quotes, escapes and runtime values are command
//! data, and arguments/assignment names are not reserved-word positions.

use crate::parser::check::SHELL_WHITESPACE;
use crate::parser::{Rule, ShellParser};
use anyhow::Result;
use pest::Parser as _;
use pest::iterators::{Pair, Pairs};
use std::iter::Peekable;

const TIME_OPTIONS: [&str; 2] = ["-p", "--"];

pub(super) fn validate(input: &str, pairs: Option<Pairs<'_, Rule>>) -> Result<()> {
    if let Some((_, message)) = compatibility_issue(input, pairs.clone()) {
        return Err(crate::shell::BatchInputError(format!("syntax error: {message}")).into());
    }
    let Some((_, header)) = pairs.and_then(|pairs| unsupported_header(input, pairs)) else {
        return Ok(());
    };
    let message = match header {
        Header::Negation => {
            return Err(crate::shell::BatchInputError(
                "syntax error: unsupported shell negation `!`; use || to handle failure".into(),
            )
            .into());
        }
        Header::Keyword(keyword) => {
            format!("syntax error: unsupported control keyword `{keyword}`")
        }
        Header::Function => "syntax error: unsupported function definition".into(),
    };
    if has_open_control(input) {
        return Err(crate::shell::BatchInputError(message).into());
    }
    anyhow::bail!(message)
}

fn may_have_foreign_syntax(input: &str) -> bool {
    input.contains("[[") || input.contains("=(") || input.contains("]=") || input.contains("]+=")
}

/// Only diagnose syntax at command and assignment positions. In particular,
/// do not reinterpret data passed to echo, or the contents of quoted strings.
pub(super) fn compatibility_issue(
    input: &str,
    pairs: Option<Pairs<'_, Rule>>,
) -> Option<(usize, &'static str)> {
    if !may_have_foreign_syntax(input) {
        return None;
    }
    if let Some(pairs) = pairs {
        let end = pairs.peek()?.as_span().end();
        let issue = parsed_issue(input, pairs);
        if issue.is_some() || end == input.len() {
            return issue;
        }
    }
    // An empty array can prevent its enclosing group or substitution
    // from being parsed at all. The editor scanner still knows the body
    // boundaries, without treating single-quoted data as shell source.
    // Inspect each body once, never recursively re-enter error recovery.
    ShellParser::parse(Rule::comment_scan, input)
        .ok()?
        .flatten()
        .find_map(|part| {
            let start = part.as_span().start();
            let (base, body) = match part.as_rule() {
                Rule::scan_substitution_body => (start, part.as_str()),
                Rule::scan_process | Rule::scan_group => {
                    let skip = part.as_str().find('(')? + 1;
                    let body = &part.as_str()[skip..];
                    (start + skip, body.strip_suffix(')').unwrap_or(body))
                }
                _ => return None,
            };
            if !may_have_foreign_syntax(body) {
                return None;
            }
            let pairs = ShellParser::parse(Rule::commands, body).ok()?;
            parsed_issue(body, pairs).map(|(at, message)| (base + at, message))
        })
}

fn parsed_issue(input: &str, pairs: Pairs<'_, Rule>) -> Option<(usize, &'static str)> {
    pairs
        .flatten()
        .filter(|p| p.as_rule() == Rule::simple_command)
        .find_map(|command| command_issue(input, command))
}

fn command_issue(input: &str, command: Pair<'_, Rule>) -> Option<(usize, &'static str)> {
    let mut words = Vec::new();
    for part in command.into_inner() {
        match part.as_rule() {
            Rule::assignment => words.push(part),
            Rule::argv0 | Rule::args => {
                words.extend(part.into_inner().filter(|p| p.as_rule() == Rule::span));
            }
            _ => {}
        }
    }
    let ctx = super::ParseContext::new();
    let argv: Vec<_> = words
        .iter()
        .map(|word| {
            let raw = word.as_str();
            if word.as_rule() == Rule::span && raw.contains(['\'', '"', '\\']) && !raw.contains('(')
            {
                super::check::literal_word(word.clone(), &ctx).unwrap_or_else(|| raw.to_owned())
            } else {
                raw.to_owned()
            }
        })
        .collect();

    let mut declaration = false;
    let mut index = 0;
    while index < words.len() {
        if !declaration {
            index += super::check::command_index(&argv[index..]);
        }
        let word = words.get(index)?;
        let offset = word.as_span().start();
        let raw = word.as_str();
        if raw.contains(['=', '['])
            && let Ok(mut prefix) = ShellParser::parse(Rule::compat_assignment, &input[offset..])
            && let Some(target) = prefix.next()
        {
            // The tolerant parser can end at '=' for an empty array. Check
            // the source directly and consume every word of a subscript.
            let value = offset + target.as_span().end();
            if target.as_str().contains('[') {
                return Some((
                    offset,
                    "unsupported array assignment to an indexed element; use a scalar variable or run the array code with bash",
                ));
            }
            if input[value..].starts_with('(') {
                return Some((
                    offset,
                    "unsupported array assignment NAME=(...); use NAME=$(...) for command substitution or run the array code with bash",
                ));
            }
            while words
                .get(index)
                .is_some_and(|p| p.as_span().start() < value)
            {
                index += 1;
            }
            continue;
        }
        if declaration {
            index += 1;
            continue;
        }
        // Bash pipeline prefixes can repeat. Leading chat input has
        // already been handled before entering the execution parser.
        if raw == "[[" || raw.starts_with("[[(") {
            return Some((
                offset,
                "unsupported [[ ... ]] conditional; use test or [ ... ] for simple tests, or run with bash",
            ));
        }
        if raw == "time" {
            index += 1;
            for flag in TIME_OPTIONS {
                if words.get(index).is_some_and(|p| p.as_str() == flag) {
                    index += 1;
                }
            }
            continue;
        }
        declaration = matches!(
            argv[index].as_str(),
            "export" | "declare" | "typeset" | "local" | "readonly"
        );
        if raw != "!" && !declaration {
            break;
        }
        index += 1;
    }
    None
}

// Keep the command position open across Bash pipeline prefixes, both in
// the execution tree and in the scanner that decides whether stdin can resume.
fn pipeline_prefix<'a>(
    word: &str,
    rest: &mut Peekable<impl Iterator<Item = Pair<'a, Rule>>>,
) -> bool {
    if word != "time" {
        return word == "!";
    }
    for flag in TIME_OPTIONS {
        rest.next_if(|token| token.as_str() == flag);
    }
    true
}

// A parenthesized condition can share a span with its keyword. Only
// split a bare opener: quotes, escapes and the '$' in 'if$(...)' matter.
fn control_word(word: &str) -> &str {
    match word.split_once('(') {
        Some((opener @ ("if" | "while" | "until" | "for"), _)) => opener,
        _ => word,
    }
}

pub(super) enum Header {
    Keyword(&'static str),
    Function,
    Negation,
}

pub(super) fn unsupported_header(input: &str, pairs: Pairs<'_, Rule>) -> Option<(usize, Header)> {
    let has_parens = input.contains('(');
    // A complete control block can let stdin resume. Defer its diagnostic
    // until we know no separate command requires stopping the batch.
    let mut first_header = None;
    'commands: for command in pairs
        .flatten()
        .filter(|p| p.as_rule() == Rule::simple_command)
    {
        let mut negation = None;
        let mut words = command
            .into_inner()
            .filter(|p| matches!(p.as_rule(), Rule::argv0 | Rule::args))
            .flat_map(Pair::into_inner)
            .filter(|p| p.as_rule() == Rule::span)
            .peekable();
        while let Some(word) = words.next() {
            let offset = word.as_span().start();
            let raw = control_word(word.as_str());
            if let Some(keyword) = dsh_types::safety_policy::compound_statement_keyword(raw)
                .filter(|word| !matches!(*word, "{" | "}" | "(" | ")"))
            {
                first_header.get_or_insert((offset, Header::Keyword(keyword)));
                continue 'commands;
            }
            // The tolerant parser can stop at the name in "name()".
            // Check the source before skipping a possible prefix like time().
            if has_parens && ShellParser::parse(Rule::function_header, &input[offset..]).is_ok() {
                first_header.get_or_insert((offset, Header::Function));
                continue 'commands;
            }
            // Keep scanning past ! so a prefixed control block or function
            // retains its own diagnostic and stdin recovery rules.
            if raw == "!" || raw.starts_with("!(") {
                negation.get_or_insert(offset);
            }
            if !pipeline_prefix(word.as_str(), &mut words) {
                break;
            }
        }
        if let Some(offset) = negation {
            return Some((offset, Header::Negation));
        }
    }
    first_header
}

#[derive(PartialEq)]
enum Block {
    End(&'static str),
    LoopHeader,
    CaseSubject,
    CaseIn,
    CasePattern,
}

// Only scan inputs already rejected by the execution parser. Its tree
// can stop before a case pattern's ')' or a function's '}', so use the
// tolerant lexical view of the entire input. Quoted text, comments and
// substitutions cannot supply a closing keyword for the surrounding script.
fn has_open_control(input: &str) -> bool {
    let Ok(mut scan) = ShellParser::parse(Rule::control_scan, input) else {
        return true;
    };
    use Block::*;
    let mut blocks = Vec::new();
    let mut command_start = true;
    let mut redirect = false;
    let mut after_compound = false;
    let mut previous = "";
    let mut tokens = scan.next().expect("scan root").into_inner().peekable();
    while let Some(token) = tokens.next() {
        let word = token.as_str();
        let prev = std::mem::replace(&mut previous, word);
        let compound_boundary = std::mem::take(&mut after_compound);
        // The continuation reader can already have collected a whole
        // multiline group. Its header was still open at the line break.
        if token.as_rule() == Rule::completion_newline && !blocks.is_empty() {
            return true;
        }

        // Pattern words (including alternatives after '|') are data,
        // even when they look like control keywords.
        if let Some(block) = blocks.last_mut() {
            match (&*block, word) {
                // A for/select body can be either do ... done or { ... }.
                // In the iteration list both openers are ordinary data.
                (LoopHeader, "do" | "{") if command_start && !redirect => {
                    *block = End(if word == "do" { "done" } else { "}" });
                    continue;
                }
                (CaseSubject, _) => {
                    *block = CaseIn;
                    continue;
                }
                (CaseIn, "in") => {
                    *block = CasePattern;
                    continue;
                }
                (End("esac"), _) if token.as_rule() == Rule::control_case_end => {
                    *block = CasePattern;
                    continue;
                }
                (CasePattern, "esac") if matches!(prev, "in" | ";;" | ";&" | ";;&") => {
                    blocks.pop();
                    command_start = true;
                    after_compound = true;
                    continue;
                }
                (CasePattern, _)
                    if word == ")" || (word.starts_with('(') && word.ends_with(')')) =>
                {
                    *block = End("esac");
                    command_start = true;
                    // The final clause can be empty: "case x in x) esac".
                    after_compound = true;
                    continue;
                }
                (CaseIn | CasePattern, _) => continue,
                _ => {}
            }
        }

        match token.as_rule() {
            Rule::completion_control
            | Rule::control_case_end
            | Rule::completion_newline
            | Rule::completion_unsupported => {
                command_start = true;
                redirect = false;
            }
            Rule::completion_redirect => redirect = true,
            Rule::completion_word
            | Rule::control_group_prefix
            | Rule::control_group
            | Rule::function_header
                if std::mem::take(&mut redirect) => {}
            // Only a group in command position can replace a separator.
            // An argument or a redirect target cannot close a block.
            Rule::control_group if command_start => after_compound = true,
            Rule::function_header | Rule::completion_word
                if command_start
                    && (token.as_rule() == Rule::function_header || word == "function") =>
            {
                // After either "f()" or "function f[()]", scan the body as
                // a compound command. A missing body owns the next line.
                let header = if word == "function" {
                    let Some(name) = tokens.next_if(|p| {
                        matches!(
                            p.as_rule(),
                            Rule::completion_word
                                | Rule::function_header
                                | Rule::control_group_prefix
                        )
                    }) else {
                        return true;
                    };
                    name
                } else {
                    token
                };
                let body = input[header.as_span().end()..].trim_start_matches(SHELL_WHITESPACE);
                if body.is_empty() || body.starts_with('#') {
                    return true;
                }
            }
            Rule::completion_word | Rule::control_group_prefix if command_start => {
                if pipeline_prefix(word, &mut tokens) {
                    continue;
                }
                // A condition or a body can start with another header.
                match word {
                    "if" => blocks.push(End("fi")),
                    "while" | "until" => blocks.push(End("done")),
                    "then" | "else" | "elif" | "do" => {}
                    "{" => blocks.push(End("}")),
                    _ if word.contains('=')
                        && ShellParser::parse(Rule::assignment, word).is_ok() => {}
                    _ => {
                        command_start = false;
                        match word {
                            "case" => blocks.push(CaseSubject),
                            "for" | "select" => {
                                blocks.push(LoopHeader);
                                // Skip the variable or arithmetic clause. Both
                                // "for x do" and "for ((...)) do" omit ';'.
                                if let Some(head) = tokens.next_if(|p| {
                                    matches!(
                                        p.as_rule(),
                                        Rule::completion_word | Rule::control_group
                                    )
                                }) {
                                    command_start = head.as_rule() == Rule::control_group
                                        || tokens.peek().is_some_and(|p| p.as_str() == "do");
                                }
                            }
                            // A prefix assignment or redirect can precede a
                            // command name, but not a closing reserved word.
                            _ if (compound_boundary || matches!(prev, ";" | "&"))
                                && matches!(blocks.last(), Some(End(end)) if *end == word) =>
                            {
                                blocks.pop();
                                // A completed compound can directly precede
                                // another reserved word, e.g. "} done" or "fi fi".
                                command_start = true;
                                after_compound = true;
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    !blocks.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;
    use crate::shell::parse::parse_execution_plan;
    use std::sync::Arc;

    #[test]
    fn all_control_words_are_rejected_only_at_unquoted_command_positions() {
        for keyword in [
            "if", "then", "elif", "else", "fi", "for", "while", "until", "do", "done", "case",
            "esac", "select", "function",
        ] {
            for input in [
                keyword.to_string(),
                format!("echo before; {keyword}; echo after"),
                format!("echo before | {keyword}"),
                format!("false && {keyword}"),
                format!("true || {keyword}"),
                format!("X=value > marker {keyword}"),
                format!("echo $({keyword})"),
                format!("echo > $({keyword})"),
                format!("X=$({keyword})"),
                format!("cat <({keyword})"),
                format!("echo > >({keyword})"),
                format!("echo ${{X:-$({keyword})}}"),
                format!("echo $((1 + $({keyword})))"),
            ] {
                let pairs = ShellParser::parse(Rule::commands, &input).expect("editor parse");
                let err = validate(&input, Some(pairs)).expect_err(&input);
                assert!(err.to_string().contains(&format!("`{keyword}`")), "{err}");
            }
            for input in [
                format!("echo {keyword}"),
                format!("echo '{keyword}'"),
                format!("'{keyword}'"),
                format!("\"{keyword}\""),
                format!("\\{keyword}"),
                format!("{keyword}''"),
                format!("./{keyword}"),
                format!("{keyword}=value"),
                format!("echo > {keyword}"),
                format!("echo $(echo {keyword})"),
                format!("echo $(({keyword}=1))"),
            ] {
                parse_execution_plan(&input, Environment::new()).expect(&input);
            }
        }
        for input in [
            "iftop",
            "$COMMAND",
            "(echo hello)",
            "echo # existing syntax",
        ] {
            parse_execution_plan(input, Environment::new()).expect(input);
        }
    }

    #[test]
    fn raw_keywords_cannot_be_hidden_by_aliases() {
        let environment = Environment::new();
        environment
            .write()
            .variable_state
            .alias
            .insert("if".into(), "echo hidden".into());
        parse_execution_plan("if false", environment).expect_err("raw syntax must win");
    }

    #[test]
    fn ambiguous_syntax_is_rejected_after_alias_expansion() {
        for replacement in ["[[ -d . ]] || echo wrong", "names=(printf doge)", "! false"] {
            let environment = Environment::new();
            environment
                .write()
                .variable_state
                .alias
                .insert("bad".into(), replacement.into());
            let err = parse_execution_plan("bad", environment).expect_err(replacement);
            assert!(err.to_string().contains("unsupported"), "{err}");
        }
    }

    #[test]
    fn aliases_are_validated_including_nested_command_positions() {
        let environment = Environment::new();
        environment
            .write()
            .variable_state
            .alias
            .insert("bad".into(), "if false; then echo wrong; fi".into());
        for input in [
            "bad",
            "echo before; bad; echo after",
            "echo $(bad)",
            "cat <(bad)",
            "X=value bad",
        ] {
            let err = parse_execution_plan(input, Arc::clone(&environment)).expect_err(input);
            assert!(
                err.to_string().contains("unsupported control keyword `if`"),
                "{err}"
            );
        }
        environment
            .write()
            .variable_state
            .alias
            .insert("words".into(), "echo if for while".into());
        for input in ["words", "echo $(words)"] {
            parse_execution_plan(input, Arc::clone(&environment)).expect(input);
        }
    }
}
