use super::Rule;
use pest::Span;
use pest::error::InputLocation;
use pest::iterators::{Pair, Pairs};
use std::cmp::min;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightKind {
    Command,
    Argument,
    Variable,
    SingleQuoted,
    DoubleQuoted,
    Redirect,
    Pipe,
    Operator,
    Background,
    ProcSubstitution,
    Error,
    Bareword,
    /// The `NAME=` half of a `NAME=value` prefix.
    Assignment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighlightToken {
    pub start: usize,
    pub end: usize,
    pub kind: HighlightKind,
}

#[derive(Debug, Default, Clone)]
pub struct HighlightResult {
    pub tokens: Vec<HighlightToken>,
    pub error: Option<HighlightToken>,
}

pub fn collect_highlight_tokens_from_pairs(
    pairs: Pairs<Rule>,
    input_len: usize,
) -> HighlightResult {
    let mut result = HighlightResult::default();
    // Initialize Vec capacity with estimated token count
    // pairs.clone().count() is heavy, so use heuristic based on input length
    result.tokens.reserve(min(input_len / 5, 256));
    for pair in pairs {
        collect_highlight_from_pair(pair, HighlightContext::None, &mut result.tokens);
    }
    result
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HighlightContext {
    None,
    Command,
    Argument,
}

fn collect_highlight_from_pair(
    pair: Pair<Rule>,
    ctx: HighlightContext,
    out: &mut Vec<HighlightToken>,
) {
    match pair.as_rule() {
        Rule::argv0 => {
            for inner in pair.into_inner() {
                collect_highlight_from_pair(inner, HighlightContext::Command, out);
            }
        }
        Rule::args => {
            for inner in pair.into_inner() {
                collect_highlight_from_pair(inner, HighlightContext::Argument, out);
            }
        }
        Rule::word | Rule::glob_word => {
            let kind = match ctx {
                HighlightContext::Command => HighlightKind::Command,
                HighlightContext::Argument => HighlightKind::Argument,
                HighlightContext::None => HighlightKind::Bareword,
            };
            push_token(pair.as_span(), kind, out);
        }
        Rule::assign_name => push_token(pair.as_span(), HighlightKind::Assignment, out),
        Rule::invocation_parameter
        | Rule::variable
        | Rule::parameter_expansion
        | Rule::quoted_parameter_expansion
        | Rule::arithmetic_expansion => push_token(pair.as_span(), HighlightKind::Variable, out),
        Rule::s_quoted => push_token(pair.as_span(), HighlightKind::SingleQuoted, out),
        // A double-quoted string is now a run of literal and variable parts, so
        // walk it and colour the variables. `write_colored_ranges_to` slices a
        // sorted, non-overlapping partition, so the gaps between parts -- the
        // quotes themselves included -- have to be emitted too.
        Rule::d_quoted => {
            // With nothing to distinguish inside, keep the string as one range.
            // Downstream passes match on a range's exact text -- the cached
            // path check upgrades a whole quoted argument to `ValidPath` -- so
            // splitting unconditionally would break them.
            if !pair.clone().into_inner().any(|inner| {
                matches!(
                    inner.as_rule(),
                    Rule::invocation_parameter
                        | Rule::variable
                        | Rule::parameter_expansion
                        | Rule::quoted_parameter_expansion
                        | Rule::arithmetic_expansion
                )
            }) {
                push_token(pair.as_span(), HighlightKind::DoubleQuoted, out);
                return;
            }

            let outer = pair.as_span();
            let mut cursor = outer.start();
            for inner in pair.clone().into_inner() {
                let span = inner.as_span();
                if span.start() > cursor {
                    push_range(cursor, span.start(), HighlightKind::DoubleQuoted, out);
                }
                match inner.as_rule() {
                    Rule::invocation_parameter
                    | Rule::variable
                    | Rule::parameter_expansion
                    | Rule::quoted_parameter_expansion
                    | Rule::arithmetic_expansion => push_token(span, HighlightKind::Variable, out),
                    _ => push_token(span, HighlightKind::DoubleQuoted, out),
                }
                cursor = span.end();
            }
            if cursor < outer.end() {
                push_range(cursor, outer.end(), HighlightKind::DoubleQuoted, out);
            }
        }
        Rule::fd_dup
        | Rule::fd_redirect_direction
        | Rule::stdout_redirect_direction
        | Rule::stderr_redirect_direction
        | Rule::stdouterr_redirect_direction
        | Rule::stdin_redirect_direction
        | Rule::stdin_redirect_direction_in => {
            push_token(pair.as_span(), HighlightKind::Redirect, out);
        }
        Rule::proc_subst_direction
        | Rule::proc_subst_direction_in
        | Rule::proc_subst_direction_out => {
            push_token(pair.as_span(), HighlightKind::ProcSubstitution, out);
        }
        Rule::pipeline_op | Rule::struct_pipe_op => {
            push_token(pair.as_span(), HighlightKind::Pipe, out)
        }
        Rule::struct_pipe_dsl => push_token(pair.as_span(), HighlightKind::Argument, out),
        Rule::background_op => push_token(pair.as_span(), HighlightKind::Background, out),
        Rule::and_op | Rule::or_op | Rule::sequential_op => {
            push_token(pair.as_span(), HighlightKind::Operator, out);
        }
        _ => {
            for inner in pair.into_inner() {
                collect_highlight_from_pair(inner, ctx, out);
            }
        }
    }
}

fn push_range(start: usize, end: usize, kind: HighlightKind, out: &mut Vec<HighlightToken>) {
    if start < end {
        out.push(HighlightToken { start, end, kind });
    }
}

fn push_token(span: Span, kind: HighlightKind, out: &mut Vec<HighlightToken>) {
    let start = span.start();
    let end = span.end();
    if start == end {
        return;
    }
    out.push(HighlightToken { start, end, kind });
}

pub fn highlight_error_token(input: &str, location: InputLocation) -> Option<HighlightToken> {
    let len = input.len();
    match location {
        InputLocation::Pos(pos) => {
            if len == 0 {
                return None;
            }
            let mut start = pos.min(len);
            if start == len {
                start = start.saturating_sub(1);
            }
            let mut end = input[start..]
                .chars()
                .next()
                .map(|ch| start + ch.len_utf8())
                .unwrap_or(start);
            if end <= start {
                end = (start + 1).min(len);
            }
            Some(HighlightToken {
                start,
                end,
                kind: HighlightKind::Error,
            })
        }
        InputLocation::Span((start, end)) => {
            if len == 0 {
                return None;
            }
            let s = start.min(len.saturating_sub(1));
            let mut e = end.min(len);
            if e <= s {
                e = (s + 1).min(len);
            }
            Some(HighlightToken {
                start: s,
                end: e,
                kind: HighlightKind::Error,
            })
        }
    }
}

#[cfg(test)]
mod invocation_tests {
    use super::*;
    use crate::parser::ShellParser;
    use pest::Parser;
    #[test]
    fn invocation_parameters_are_highlighted_inside_and_outside_quotes() {
        let source = r#"echo $1 "${10}:$#:$@:$*" "${X:-(echo hi)}""#;
        let pairs = ShellParser::parse(Rule::commands, source).unwrap();
        let result = collect_highlight_tokens_from_pairs(pairs, source.len());
        let variables: Vec<_> = result
            .tokens
            .iter()
            .filter(|token| token.kind == HighlightKind::Variable)
            .map(|token| &source[token.start..token.end])
            .collect();
        assert_eq!(
            variables,
            ["$1", "${10}", "$#", "$@", "$*", "${X:-(echo hi)}"]
        );
    }

    #[test]
    fn numbered_file_redirects_are_highlighted_as_redirects() {
        let source = "cat 0<in 1>out 2>err";
        let pairs = ShellParser::parse(Rule::commands, source).unwrap();
        let result = collect_highlight_tokens_from_pairs(pairs, source.len());
        let redirects: Vec<_> = result
            .tokens
            .iter()
            .filter(|token| token.kind == HighlightKind::Redirect)
            .map(|token| &source[token.start..token.end])
            .collect();
        assert_eq!(redirects, ["0<", "1>", "2>"]);
    }
}
