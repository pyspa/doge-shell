//! Shell continuation detection and logical line assembly for script input.

use super::{Rule, ShellParser};
use pest::Parser as _;
use std::borrow::Cow;

// `sp` and line breaks in shell.pest. Other Unicode whitespace is word content.
pub(crate) const SHELL_WHITESPACE: [char; 4] = [' ', '\t', '\r', '\n'];

/// Skip active continuations before the first command token without parsing its body.
pub(crate) fn after_leading_continuations(mut input: &str) -> &str {
    while let Some(rest) = input
        .trim_start_matches(SHELL_WHITESPACE)
        .strip_prefix("\\\n")
    {
        input = rest;
    }
    input
}

/// Remove active backslash-newline pairs before shell tokenization. Quotes,
/// comments and embedded Lisp retain the bytes their own grammar consumes.
pub(crate) fn join_continued_lines(input: &str) -> Cow<'_, str> {
    if !input.contains("\\\n") {
        return Cow::Borrowed(input);
    }
    let Ok(pairs) = ShellParser::parse(Rule::comment_scan, input) else {
        return Cow::Borrowed(input);
    };
    let mut joined = String::new();
    let mut start = 0;
    for pair in pairs
        .flatten()
        .filter(|p| p.as_rule() == Rule::line_continuation)
    {
        let span = pair.as_span();
        joined.push_str(&input[start..span.start()]);
        start = span.end();
    }
    if start == 0 {
        return Cow::Borrowed(input);
    }
    joined.push_str(&input[start..]);
    Cow::Owned(joined)
}

/// Hide complete quoted words from delimiter and operator detection. Unlike
/// comments they must remain non-whitespace, so e.g. `echo | ""` is complete.
/// None means a quote is still open, even inside a nested expansion.
fn continuation_source(input: &str) -> Option<Cow<'_, str>> {
    let Ok(pairs) = ShellParser::parse(Rule::comment_scan, input) else {
        return Some(Cow::Borrowed(input));
    };
    let mut masked = None;
    let mut covered = 0;
    for pair in pairs.flatten() {
        let fill = match pair.as_rule() {
            Rule::scan_unclosed_quote => return None,
            Rule::comment => b' ',
            Rule::scan_single | Rule::scan_double => b'x',
            _ => continue,
        };
        let span = pair.as_span();
        if span.start() >= covered {
            masked.get_or_insert_with(|| input.as_bytes().to_vec())[span.start()..span.end()]
                .fill(fill);
            covered = span.end();
        }
    }
    Some(match masked {
        Some(bytes) => Cow::Owned(String::from_utf8(bytes).expect("whole spans preserve UTF-8")),
        None => Cow::Borrowed(input),
    })
}

#[derive(Default, PartialEq)]
enum Continuation {
    #[default]
    Complete,
    NextLine,
    Open,
    PlainSplice,
    Quoted(char),
}

// These prefixes prove only that *more* input is required. A shell metacharacter
// outside this small subset (including a comment or an escape) sends the whole
// buffer back to the grammar. Never decide completeness from a suffix alone.
fn simple_continuation(previous: &Continuation, line: &str) -> Option<Continuation> {
    let plain = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" \t_./-=:".contains(&b))
    };
    let (quote, body) = match previous {
        Continuation::Quoted(q) => (*q, line),
        Continuation::Complete | Continuation::PlainSplice => {
            if let Some(prefix) = line.strip_suffix('\\')
                && plain(prefix)
            {
                return Some(Continuation::PlainSplice);
            }
            let index = line.find(['\'', '"'])?;
            if !plain(&line[..index]) {
                return None;
            }
            (line.as_bytes()[index] as char, &line[index + 1..])
        }
        _ => return None,
    };
    // Inside double quotes an expansion can introduce nested shell syntax.
    // A literal newline cannot join a '$' to a following '(' or '{'.
    if body.contains(quote)
        || (quote == '"' && (body.contains('\\') || body.contains("$(") || body.contains("${")))
    {
        return None;
    }
    Some(Continuation::Quoted(quote))
}

/// Collect physical lines for stdin execution and syntax-only checks. Only the
/// full grammar may decide that a command is complete.
#[derive(Default)]
pub(crate) struct ScriptInput {
    text: String,
    state: Continuation,
}

impl ScriptInput {
    /// A complete line stays borrowed until the next push. At EOF only an
    /// unfinished command still needs to be evaluated or diagnosed.
    pub(crate) fn remainder(&self) -> &str {
        if self.state == Continuation::Complete {
            ""
        } else {
            &self.text
        }
    }

    pub(crate) fn push_line(&mut self, line: &str) -> Option<&str> {
        if self.state == Continuation::Complete {
            self.text.clear();
        }
        let content = line
            .strip_suffix("\r\n")
            .or_else(|| line.strip_suffix('\n'))
            .unwrap_or(line);
        self.text.push_str(content);

        // A plain body line cannot close a previously open quote or group.
        // Re-scan at a possible closer or when escapes, expansions or the
        // structured pipe grammar could change the interpretation of a prefix.
        if let Some(state) = simple_continuation(&self.state, content) {
            self.state = state;
        } else if self.state != Continuation::Open
            || content.contains(['\'', '"', ')', ']', '}', '\\', '$', '|'])
        {
            self.state = if crate::ai_task_input::classify(&self.text).is_some() {
                // The !& shortcut takes literal text, even unmatched quotes.
                Continuation::Complete
            } else {
                continuation(&self.text)
            };
            if self.state == Continuation::Open && self.text.contains(['\\', '$', '|']) {
                self.state = Continuation::NextLine;
            }
        }
        if self.state == Continuation::Complete {
            return Some(&self.text);
        }
        // Keep the real line break even at EOF. A final backslash joins it,
        // whereas a bare final backslash is incomplete.
        if line.ends_with('\n') {
            self.text.push('\n');
        }
        None
    }
}

/// Checks if the input string is incomplete and more input is expected.
/// This happens if:
/// 1. There are unclosed quotes (' or ").
/// 2. There are unclosed delimiters ((, [, {).
/// 3. The line ends with a backslash (\).
/// 4. The line ends with an operator that expects more input (|, &&, ||).
pub fn is_incomplete_input(input: &str) -> bool {
    continuation(input) != Continuation::Complete
}

fn continuation(input: &str) -> Continuation {
    let joined = join_continued_lines(input);
    let Some(masked) = continuation_source(&joined) else {
        return Continuation::Open;
    };
    let input = masked.as_ref();
    let trimmed = input.trim_end_matches(SHELL_WHITESPACE);
    let mut quote_char = None;
    let mut in_backslash = false;
    let mut braces = Vec::new();
    let mut trailing_operator = false;

    for (index, c) in input.char_indices() {
        if in_backslash {
            in_backslash = false;
            continue;
        }

        if let Some(q) = quote_char {
            if c == '\\' && q == '"' {
                in_backslash = true;
            } else if c == q {
                quote_char = None;
            }
        } else {
            // Only an unquoted, unescaped operator can request continuation.
            // Check every suffix start: in `\||` the final `|` is still real.
            trailing_operator |= matches!(trimmed.get(index..), Some("|" | "|:" | "&&" | "||"));
            match c {
                '\\' => in_backslash = true,
                '\'' | '"' => quote_char = Some(c),
                '(' | '[' | '{' => braces.push(c),
                ')' => {
                    if let Some(last) = braces.last()
                        && *last == '('
                    {
                        braces.pop();
                    }
                }
                ']' => {
                    if let Some(last) = braces.last()
                        && *last == '['
                    {
                        braces.pop();
                    }
                }
                '}' => {
                    if let Some(last) = braces.last()
                        && *last == '{'
                    {
                        braces.pop();
                    }
                }
                _ => {}
            }
        }
    }

    if quote_char.is_some() || !braces.is_empty() {
        Continuation::Open
    } else if in_backslash || trailing_operator {
        Continuation::NextLine
    } else {
        Continuation::Complete
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_input_tracks_open_constructs_until_a_possible_closer() {
        for (start, end) in [
            ("echo \"", "\""),
            ("echo '", "'"),
            ("(", ")"),
            ("echo [", "]"),
        ] {
            let mut script = ScriptInput::default();
            let mut expected = format!("{start}\n");
            assert!(script.push_line(&expected).is_none());
            for _ in 0..512 {
                assert!(script.push_line("あいうえお\r\n").is_none());
                assert!(matches!(
                    script.state,
                    Continuation::Open | Continuation::Quoted(_)
                ));
                expected.push_str("あいうえお\n");
            }
            expected.push_str(end);
            assert_eq!(script.push_line(end), Some(expected.as_str()));
            assert_eq!(script.remainder(), "");
            assert_eq!(script.push_line("echo next\n"), Some("echo next"));
        }
    }

    #[test]
    fn simple_continuations_keep_their_proof_until_complex_syntax() {
        for (start, middle, end) in [
            ("echo arg\\", "more\\", "done"),
            ("echo \"$HOME", "more|$USER", "done\""),
            ("echo 'a|b", "$()\\", "done'"),
        ] {
            let mut script = ScriptInput::default();
            let mut text = String::new();
            for line in std::iter::once(start).chain(std::iter::repeat_n(middle, 128)) {
                text.push_str(line);
                text.push('\n');
                assert!(script.push_line(&format!("{line}\r\n")).is_none());
                assert!(matches!(
                    script.state,
                    Continuation::PlainSplice | Continuation::Quoted(_)
                ));
                assert_eq!(script.remainder(), text);
            }
            text.push_str(end);
            assert_eq!(script.push_line(end), Some(text.as_str()));
        }
    }

    #[test]
    fn script_boundaries_match_full_rescans() {
        for start in [
            "echo \"$HOME",
            "echo \"a|b",
            "echo '$|\\",
            "echo abc\\",
            "  \\",
            "echo a\\\\",
            "echo \"",
            "echo '",
            "echo (",
            "echo [",
            "echo {",
            "echo a |",
            "echo &&",
            "echo \\",
            "echo # '",
            "!& literal '",
            "echo $(echo \"",
            "echo \"${X:-",
            "echo $((1 +",
            "echo |: (list \"",
            "echo 'a\\'",
            "echo \"a\\",
        ] {
            for middle in [
                "",
                " \t",
                "next",
                "# comment",
                "( { [",
                "!& literal",
                "λ🐕",
                "'",
                "\"",
                "a\\\"",
                "x \\",
                "$((1))",
                "${a:-\"b\"}",
                "|: (list 'a)",
                ")]}",
            ] {
                let mut script = ScriptInput::default();
                let mut expected = String::new();
                let source = format!("{start}\r\n{middle}\nordinary\n'\" ) ] }}\nlast\\");
                for line in source.split_inclusive('\n') {
                    let content = line
                        .strip_suffix("\r\n")
                        .or_else(|| line.strip_suffix('\n'))
                        .unwrap_or(line);
                    expected.push_str(content);
                    let more = crate::ai_task_input::classify(&expected).is_none()
                        && is_incomplete_input(&expected);
                    assert_eq!(
                        script.push_line(line),
                        (!more).then_some(expected.as_str()),
                        "{source:?} at {line:?}"
                    );
                    if !more {
                        expected.clear();
                    } else if line.ends_with('\n') {
                        expected.push('\n');
                    }
                    assert_eq!(script.remainder(), expected, "{source:?}");
                }
            }
        }
    }

    #[test]
    fn joining_shell_lines_preserves_embedded_languages_and_escaped_bytes() {
        for (input, expected) in [
            (
                "echo x |\\\n: (list \"a\\\nb\")",
                "echo x |: (list \"a\\\nb\")",
            ),
            (
                "echo x |:\n(list \"a\\\nb\")",
                "echo x |:\n(list \"a\\\nb\")",
            ),
            (
                "echo x |: where x == \"a\\\nb\"",
                "echo x |: where x == \"a\\\nb\"",
            ),
            ("echo a\\\\\\\nb", "echo a\\\\b"),
            ("echo a\\\n#tag", "echo a#tag"),
            ("echo \"${NA\\\nME:-'a\\\nb'}\"", "echo \"${NAME:-'ab'}\""),
            ("echo x ${A:-#\\\nword}", "echo x ${A:-#word}"),
            ("echo \"$\\\n((1)\\\n)\"\\\n#tag", "echo \"$((1))\"#tag"),
        ] {
            assert_eq!(join_continued_lines(input), expected, "{input:?}");
        }
    }

    #[test]
    fn escaped_operator_suffixes_are_complete() {
        for input in [
            r"echo \|",
            r"echo \|:",
            r"echo \&\&",
            r"echo \|\|",
            r"echo \&&",
            r"echo \\\|",
            r"echo \\\|:",
            "echo \\|  \t",
            "echo \\|\n",
            "echo \\| # tail | &&",
            "echo '\\|'",
            "echo \"|:\"",
            "echo $(echo \\|)",
            "echo ${X:-\\|}",
            "echo 日本語\\|",
            "echo |\\\n\u{a0}",
        ] {
            assert!(!is_incomplete_input(input), "{input:?}");
        }
    }

    #[test]
    fn real_operator_suffixes_after_escapes_still_continue() {
        for input in [
            r"echo \||",
            r"echo \&&&",
            r"echo \|||",
            r"echo \\|",
            r"echo \\|:",
            r"echo \\&&",
            r"echo \\||",
            "echo | \n",
            "echo && # ignored\n",
            "echo |: # ignored",
            "echo $(echo \\|",
            "echo \"unclosed \\|",
            "echo \\| |",
        ] {
            assert!(is_incomplete_input(input), "{input:?}");
        }
    }

    #[test]
    fn comments_do_not_request_continuation_or_hide_real_incompleteness() {
        for input in [
            "# \" ( { [ \\",
            "echo OK # | && || |:",
            "echo OK # )\necho NEXT",
            "echo \"$(echo x # \" )\n)\"",
            "echo ${X:-$(echo x # )\n)}",
            "echo ${X:-(echo x # \" )\n)}",
            "echo $((1 + $(echo 1 # )\n)))",
        ] {
            assert!(!is_incomplete_input(input), "{input}");
        }
        for input in [
            "echo | # ignored",
            "echo && # ignored",
            "echo |: # ignored",
            "echo $(echo x # )",
            "echo <(echo x # )",
            "echo 'unclosed # literal",
            "echo \"unclosed # literal",
            "echo a#b '\"",
            "echo \\#escaped \"",
        ] {
            assert!(is_incomplete_input(input), "{input}");
        }
    }

    #[test]
    fn comment_scan_matches_execution_grammar_and_preserves_offsets() {
        for input in [
            "echo \"${X:-'$(echo x # comment\n)'}\" # tail",
            "echo \"${X:?'$(echo x # literal)'}\" # tail",
            "echo 日本語 # \" ( \\",
            "echo a#b ''#c \"\"#d $X#e $(echo x)#f # tail",
            "X=#value echo $# ${#} # tail\necho NEXT",
            "echo \"$(echo x # \" )\n)\" # tail",
            "echo ${X:-#literal $(echo x # )\n)} # tail",
            "echo ${X:-(echo x # \" )\n)} # tail",
            "echo \"${X:-(echo x # data\n)}\" # tail",
            "echo \"${X:-${Y:-<(echo x # data\n)}}\" # tail",
            "echo \"${X:-$(echo x # comment\n)}\" # tail",
            "echo \"$((1+(${X:-(2 # data\n)})))\" # tail",
            "echo $((1 + $(echo 1 # )\n))) # tail",
            "echo <(echo x # )\n) >(echo y # )\n) # tail",
            "echo x |: (list \"#t\" #t) # tail",
            "echo x |: where name == \"#name\" # tail",
        ] {
            let spans = |rule| {
                ShellParser::parse(rule, input)
                    .unwrap()
                    .flatten()
                    .filter(|pair| pair.as_rule() == Rule::comment)
                    .map(|pair| (pair.as_span().start(), pair.as_span().end()))
                    .collect::<Vec<_>>()
            };
            let execution_spans = spans(Rule::commands);
            assert_eq!(execution_spans, spans(Rule::comment_scan), "{input}");
            let root = ShellParser::parse(Rule::comment_scan, input)
                .unwrap()
                .next()
                .unwrap();
            let masked = super::super::source_without_comments(root);
            assert_eq!(masked.len(), input.len());
            for (index, byte) in input.bytes().enumerate() {
                if execution_spans
                    .iter()
                    .any(|(start, end)| (*start..*end).contains(&index))
                {
                    assert_eq!(masked.as_bytes()[index], b' ');
                } else {
                    assert_eq!(masked.as_bytes()[index], byte);
                }
            }
        }
    }

    #[test]
    fn quoted_continuations_follow_nested_shell_tokens() {
        for (head, tail) in [
            (r#"echo "$(echo "start"#, r#"end")""#),
            (r#"echo "${X:-"start"#, r#"end"}""#),
            (r#"echo "$(echo 'a"b"#, r#"c')""#),
            (r"echo 'it\'s", "done'"),
            (r#"echo "$(echo "界[ |"#, r#") #")""#),
        ] {
            assert!(is_incomplete_input(head), "{head}");
            let closed = format!("{head}\n{tail}");
            assert!(!is_incomplete_input(&closed), "{closed}");
            assert!(is_incomplete_input(&format!("{closed} && # next")));
        }
        assert!(!is_incomplete_input(r#"echo "${X:-'a\'}""#));
        assert!(is_incomplete_input(r#"echo "${X:-'a\'$(printf b)'}""#));
        assert!(!is_incomplete_input(r#"echo | "" # comment"#));
    }

    #[test]
    fn pid_does_not_start_a_nested_expansion() {
        for line in [
            r#"echo "$$(""#,
            r#"echo "$${""#,
            r#"echo "${X:-$$(}""#,
            "echo \"$\\\n$(\"",
            r#"echo "$$$(echo "ok")""#,
        ] {
            assert!(!is_incomplete_input(line), "{line}");
        }
        assert!(is_incomplete_input(r#"echo "$$$(echo "start"#));
    }

    #[test]
    fn arithmetic_and_grouped_substitutions_have_distinct_closers() {
        for (head, tail) in [
            (r#"echo "$((echo one); echo "start"#, r#"end")""#),
            (r#"echo "$((1 + (2 * 3)"#, r#"))""#),
            (r#"echo "$((2 << 1)"#, r#")""#),
        ] {
            assert!(is_incomplete_input(head), "{head}");
            assert!(!is_incomplete_input(&format!("{head}{tail}")));
        }
    }

    #[test]
    fn test_quotes() {
        assert!(is_incomplete_input("'hello"));
        assert!(is_incomplete_input("\"hello"));
        assert!(!is_incomplete_input("'hello'"));
        assert!(!is_incomplete_input("\"hello\""));
        assert!(is_incomplete_input("\"hello\\\"")); // escaped quote inside
    }

    #[test]
    fn test_braces() {
        assert!(is_incomplete_input("(hello"));
        assert!(!is_incomplete_input("(hello)"));
        assert!(is_incomplete_input("{hello"));
        assert!(!is_incomplete_input("{hello}"));
        assert!(is_incomplete_input("[hello"));
        assert!(!is_incomplete_input("[hello]"));
        assert!(is_incomplete_input("({["));
        assert!(!is_incomplete_input("({[]})"));
    }

    #[test]
    fn test_backslash() {
        assert!(is_incomplete_input("hello \\"));
        assert!(!is_incomplete_input("hello \\ world"));
        assert!(!is_incomplete_input("hello \\\\"));
    }

    #[test]
    fn test_operators() {
        assert!(is_incomplete_input("hello |"));
        assert!(is_incomplete_input("hello &&"));
        assert!(is_incomplete_input("hello ||"));
        assert!(!is_incomplete_input("hello | world"));
    }

    #[test]
    fn test_struct_pipe_operator() {
        // `cmd |:` alone ends in `:`, not `|`, so it needs its own check.
        assert!(is_incomplete_input("ps aux |:"));
        assert!(!is_incomplete_input("ps aux |: where cpu > 5"));
        // A trailing bare `|` inside a `|:` DSL is still a continuation, the
        // same as an ordinary trailing pipe.
        assert!(is_incomplete_input("ps aux |: where cpu > 5 |"));
    }
}
