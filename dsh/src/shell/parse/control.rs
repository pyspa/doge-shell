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

pub(super) fn validate(input: &str, pairs: Pairs<'_, Rule>) -> Result<()> {
    let has_parens = input.contains('(');
    let Some(message) = pairs.flatten().find_map(|pair| {
        if let Some(keyword) = keyword(&pair) {
            return Some(format!(
                "syntax error: unsupported control keyword `{keyword}`"
            ));
        }
        // The tolerant parser can stop at the name in "name()". Match
        // against the original source, and only at command positions.
        if has_parens
            && pair.as_rule() == Rule::argv0
            && ShellParser::parse(Rule::function_header, &input[pair.as_span().start()..]).is_ok()
        {
            return Some("syntax error: unsupported function definition".to_owned());
        }
        None
    }) else {
        return Ok(());
    };

    if has_open_control(input) {
        return Err(crate::shell::BatchInputError(message).into());
    }
    anyhow::bail!(message)
}

pub(super) fn keyword(pair: &Pair<'_, Rule>) -> Option<&'static str> {
    if pair.as_rule() != Rule::argv0 {
        return None;
    }
    dsh_types::safety_policy::compound_statement_keyword(pair.as_str())
        .filter(|word| !matches!(*word, "{" | "}" | "(" | ")"))
}

#[derive(PartialEq)]
enum Block {
    End(&'static str),
    Function,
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
    let mut previous = "";
    for token in scan.next().expect("scan root").into_inner() {
        let word = token.as_str();
        let prev = std::mem::replace(&mut previous, word);
        // The continuation reader can already have collected a whole
        // multiline group. Its header was still open at the line break.
        if token.as_rule() == Rule::completion_newline && !blocks.is_empty() {
            return true;
        }

        // Pattern words (including alternatives after '|') are data,
        // even when they look like control keywords.
        if let Some(block) = blocks.last_mut() {
            match (&*block, word) {
                (CaseSubject, _) => {
                    *block = CaseIn;
                    continue;
                }
                (CaseIn, "in") => {
                    *block = CasePattern;
                    continue;
                }
                (End("esac"), ";") if prev == ";" => {
                    *block = CasePattern;
                    continue;
                }
                (CasePattern, "esac") if matches!(prev, "in" | ";") => {
                    blocks.pop();
                    command_start = false;
                    continue;
                }
                (CasePattern, _)
                    if word == ")" || (word.starts_with('(') && word.ends_with(')')) =>
                {
                    *block = End("esac");
                    command_start = true;
                    continue;
                }
                (CaseIn | CasePattern, _) => continue,
                (Function, "{") => {
                    *block = End("}");
                    command_start = true;
                    continue;
                }
                _ => {}
            }
        }

        match token.as_rule() {
            Rule::completion_control | Rule::completion_newline | Rule::completion_unsupported => {
                command_start = true;
                redirect = false;
            }
            Rule::completion_redirect => redirect = true,
            Rule::completion_word | Rule::function_header if std::mem::take(&mut redirect) => {}
            Rule::function_header if command_start => {
                // The body may start with another control header, or be a
                // compound command on the next logical line.
                let body = input[token.as_span().end()..].trim_start_matches(SHELL_WHITESPACE);
                if body.is_empty() || body.starts_with('#') {
                    return true;
                }
            }
            Rule::completion_word if command_start => {
                // A condition or a body can start with another header.
                match word {
                    "if" => blocks.push(End("fi")),
                    "while" | "until" => blocks.push(End("done")),
                    "then" | "else" | "elif" | "do" | "!" => {}
                    "{" => blocks.push(End("}")),
                    _ if word.contains('=')
                        && ShellParser::parse(Rule::assignment, word).is_ok() => {}
                    _ => {
                        command_start = false;
                        match word {
                            "case" => blocks.push(CaseSubject),
                            "for" | "select" => blocks.push(End("done")),
                            "function" => blocks.push(Function),
                            // A prefix assignment or redirect can precede a
                            // command name, but not a closing reserved word.
                            _ if matches!(prev, ";" | "&")
                                && matches!(blocks.last(), Some(End(end)) if *end == word) =>
                            {
                                blocks.pop();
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
                let err = validate(&input, pairs).expect_err(&input);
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
