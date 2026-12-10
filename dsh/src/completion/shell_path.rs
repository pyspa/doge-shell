//! Shell-word insertion and quote-style normalization for completion.
//! Providers and caches carry raw literal words (e.g. `hello world`); explicit
//! built-in metadata identifies variable/home syntax. Prepared candidates keep
//! display/preview values raw while selectors output encoded source. Legacy
//! direct Lisp String replacements already contain source and bypass this step.
use crate::completion::display::{Candidate, ShellSyntaxKind};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellPathStyle {
    Plain,
    Escaped,
    SingleQuoted { closed: bool },
    DoubleQuoted { closed: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellPathToken {
    normalized: String,
    style: ShellPathStyle,
}

impl ShellPathToken {
    pub fn from_raw(raw: &str) -> Self {
        let style = detect_style(raw);
        let normalized = decode_literal_word(raw);

        Self { normalized, style }
    }

    #[cfg(test)]
    fn normalized(&self) -> &str {
        &self.normalized
    }

    fn encode_syntax(&self, text: &str, kind: ShellSyntaxKind) -> String {
        match self.style {
            // Variables expand inside double quotes; homes do not. Single
            // quotes intentionally make both literal, preserving quote context.
            ShellPathStyle::DoubleQuoted { closed } if kind == ShellSyntaxKind::Variable => {
                format!("\"{text}{}", if closed { "\"" } else { "" })
            }
            ShellPathStyle::Plain | ShellPathStyle::Escaped => text.to_string(),
            _ => self.encode(text),
        }
    }

    fn encode_home_path(&self, path: &str) -> String {
        if matches!(self.style, ShellPathStyle::Plain | ShellPathStyle::Escaped)
            && let Some(tail) = path.strip_prefix("~/")
        {
            format!("~/{}", escape_unquoted(tail))
        } else {
            self.encode(path)
        }
    }

    fn encode_path(&self, path: &str) -> String {
        // Quoting does not prevent a leading dash from becoming a command
        // option (or stdin for a lone '-'). Keep filesystem words explicit.
        if path.starts_with('-') {
            self.encode(&format!("./{path}"))
        } else {
            self.encode(path)
        }
    }

    pub fn encode(&self, path: &str) -> String {
        match self.style {
            ShellPathStyle::Plain | ShellPathStyle::Escaped => escape_unquoted(path),
            ShellPathStyle::SingleQuoted { closed } => {
                // A trailing backslash would escape the closing single quote
                // in doge's grammar. Double quotes can represent it faithfully.
                if path.ends_with('\\') {
                    return format!(
                        "\"{}{}",
                        escape_double_quoted(path),
                        if closed { "\"" } else { "" }
                    );
                }
                let escaped = escape_single_quoted(path);
                if closed {
                    format!("'{}'", escaped)
                } else {
                    format!("'{}", escaped)
                }
            }
            ShellPathStyle::DoubleQuoted { closed } => {
                let escaped = escape_double_quoted(path);
                if closed {
                    format!("\"{}\"", escaped)
                } else {
                    format!("\"{}", escaped)
                }
            }
        }
    }
}

pub(crate) fn normalize_path_token(raw: &str) -> String {
    ShellPathToken::from_raw(raw).normalized
}

pub(crate) fn format_path_for_token(path: &str, raw_token: &str) -> String {
    let token = ShellPathToken::from_raw(raw_token);
    // This entry is a path producer with the original source token, not an
    // arbitrary external candidate. Only unquoted `~/` source requests expand.
    if raw_token.starts_with("~/") {
        token.encode_home_path(path)
    } else {
        token.encode_path(path)
    }
}

/// A trailing backslash needs double quotes in doge's grammar. Such a
/// candidate cannot be appended inside an already typed single quote.
pub(crate) fn preserves_path_quote(raw: &str, candidate: &str) -> bool {
    !candidate.ends_with('\\') || !matches!(detect_style(raw), ShellPathStyle::SingleQuoted { .. })
}

pub fn format_candidates_for_token(
    candidates: Vec<Candidate>,
    raw_token: Option<&str>,
) -> Vec<Candidate> {
    format_token_candidates(candidates, raw_token.unwrap_or_default(), false)
}

pub(super) fn prepare_tab_candidates_for_token(
    candidates: Vec<Candidate>,
    raw_token: Option<&str>,
) -> Vec<Candidate> {
    format_token_candidates(candidates, raw_token.unwrap_or_default(), true)
}

fn format_token_candidates(
    candidates: Vec<Candidate>,
    raw_token: &str,
    explicit: bool,
) -> Vec<Candidate> {
    // An empty token still needs a style so that candidates carrying spaces are
    // escaped when completion starts on a fresh word.
    let token = ShellPathToken::from_raw(raw_token);
    let open_quote = explicit.then(|| quote_at_end(raw_token)).flatten();

    candidates
        .into_iter()
        .map(|candidate| {
            // Formatting is idempotent: caches contain raw candidates, selectors
            // receive Prepared candidates. Display and previews retain raw values.
            if matches!(
                candidate,
                Candidate::Prepared { .. } | Candidate::History { .. }
            ) {
                return candidate;
            }
            let insertion = if let Some(quote) = open_quote
                && let Some(is_dir) = path_kind(&candidate)
            {
                let mut path = candidate.get_display_name().to_string();
                if is_dir && !path.ends_with('/') {
                    path.push('/');
                }
                let mut quoted = token.clone();
                quoted.style = match quote {
                    '\'' => ShellPathStyle::SingleQuoted { closed: !is_dir },
                    _ => ShellPathStyle::DoubleQuoted { closed: !is_dir },
                };
                if matches!(candidate, Candidate::HomePath(_))
                    && raw_token.starts_with("~/")
                    && let Some(tail) = path.strip_prefix("~/")
                {
                    format!("~/{}", quoted.encode(tail))
                } else {
                    quoted.encode_path(&path)
                }
            } else {
                match &candidate {
                    Candidate::HomePath(candidate) => {
                        token.encode_home_path(candidate.get_display_name())
                    }
                    Candidate::ShellSyntax { kind, text, .. } => token.encode_syntax(text, *kind),
                    Candidate::Path(path) | Candidate::File { path, .. } => token.encode_path(path),
                    _ => token.encode(candidate.get_display_name()),
                }
            };
            Candidate::Prepared {
                candidate: Box::new(candidate),
                insertion,
            }
        })
        .collect()
}

fn path_kind(candidate: &Candidate) -> Option<bool> {
    match candidate {
        Candidate::Path(path) => Some(path.ends_with('/')),
        Candidate::File { is_dir, .. } => Some(*is_dir),
        Candidate::HomePath(candidate) => path_kind(candidate),
        _ => None,
    }
}

fn detect_style(raw: &str) -> ShellPathStyle {
    for quote in ['"', '\''] {
        if raw.starts_with(quote)
            && let Some(closed) = wrapping_quote(raw, quote)
        {
            return if quote == '"' {
                ShellPathStyle::DoubleQuoted { closed }
            } else {
                ShellPathStyle::SingleQuoted { closed }
            };
        }
    }
    if raw.contains('\\') {
        ShellPathStyle::Escaped
    } else {
        ShellPathStyle::Plain
    }
}

/// Preserve quote style only when one quote wraps the entire word (or is
/// unfinished). `"he"llo` is a concatenation, not an unfinished double quote.
fn wrapping_quote(raw: &str, quote: char) -> Option<bool> {
    let mut chars = raw.char_indices().skip(1).peekable();
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\'
            && chars.peek().is_some_and(|(_, next)| {
                if quote == '\'' {
                    *next == '\''
                } else {
                    matches!(next, '$' | '"' | '\\' | '`')
                }
            })
        {
            chars.next();
        } else if ch == quote {
            return (offset + ch.len_utf8() == raw.len()).then_some(true);
        }
    }
    Some(false)
}

/// Decode literal source spelling only. Never expand variables, globs or
/// substitutions. Adjacent quoted/unquoted parts form one search word; an
/// unfinished quote is accepted at the cursor just like a complete quote.
pub(crate) fn decode_literal_word(raw: &str) -> String {
    let mut result = String::with_capacity(raw.len());
    let mut quote = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if quote != Some('\'') && chars.next_if_eq(&'\n').is_some() {
                continue;
            }
            let escaped = chars
                .peek()
                .is_some_and(|next| is_literal_escape(quote, *next));
            if escaped {
                result.push(chars.next().unwrap());
            } else {
                result.push(ch);
            }
        } else if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else {
            result.push(ch);
        }
    }
    result
}

pub(super) fn is_literal_escape(quote: Option<char>, next: char) -> bool {
    match quote {
        Some('\'') => next == '\'',
        Some('"') => matches!(next, '$' | '"' | '\\' | '`'),
        _ => true,
    }
}

pub(super) fn encode_fragment(text: &str, quote: Option<char>) -> String {
    match quote {
        // Keep single-quote state while encoding final backslashes outside it.
        Some('\'') if text.ends_with('\\') => {
            let body = text.trim_end_matches('\\');
            format!(
                "{}'{}'",
                escape_single_quoted(body),
                escape_unquoted(&text[body.len()..])
            )
        }
        Some('\'') => escape_single_quoted(text),
        Some('"') => escape_double_quoted(text),
        _ if text.contains('\n') => format!("\"{}\"", escape_double_quoted(text)),
        _ => escape_unquoted(text),
    }
}

pub(crate) fn escape_unquoted(path: &str) -> String {
    if path.is_empty() {
        return "''".to_string();
    }
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '\\' | '"'
                    | '\''
                    | '|'
                    | '&'
                    | ';'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '$'
                    | '`'
                    | '{'
                    | '}'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '#'
                    | '~'
                    | '='
            )
        {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_single_quoted(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '\'' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn escape_double_quoted(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Whether replacing a whole path word could remove shell expansion syntax.
pub(super) fn is_literal_path_word(raw: &str, mut quote: Option<char>) -> bool {
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && chars
                .next_if(|next| is_literal_escape(quote, *next))
                .is_some()
        {
            continue;
        }
        if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if quote != Some('\'') && matches!(ch, '$' | '`')
            || quote.is_none() && matches!(ch, '*' | '?' | '[' | '{' | '}' | '(' | ')')
        {
            return false;
        }
    }
    true
}

/// Tolerant literal quote state; shares decode_literal_word's escape rules.
pub(crate) fn quote_at_end(raw: &str) -> Option<char> {
    let mut quote = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && chars.peek().is_some_and(|next| match quote {
                Some('\'') => *next == '\'',
                Some('"') => matches!(next, '$' | '"' | '\\' | '`'),
                _ => true,
            })
        {
            chars.next();
        } else if Some(ch) == quote {
            quote = None;
        } else if quote.is_none() && matches!(ch, '\'' | '"') {
            quote = Some(ch);
        }
    }
    quote
}

/// The option name can open a quote before the selected value begins.
pub(crate) fn inherited_completion_quote(input: &str, start: usize) -> Option<char> {
    if input.chars().take(start).last() != Some('=') {
        return None;
    }
    let token = super::shell_token::token_at_char_cursor(
        input,
        start,
        super::shell_token::SeparatorMode::CompletionRange,
    )?;
    let prefix: String = input
        .chars()
        .skip(token.char_start)
        .take(start - token.char_start)
        .collect();
    quote_at_end(&prefix)
}

/// Decode a selector query with the same inherited quote context as insertion.
pub(crate) fn query_for_range(input: &str, start: usize, end: usize) -> String {
    let raw: String = input
        .chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect();
    if let Some(quote) = inherited_completion_quote(input, start) {
        decode_literal_word(&format!("{quote}{raw}"))
    } else {
        decode_literal_word(&raw)
    }
}

/// Inline values can start inside a quote opened by their option name, e.g.
/// `"--mode=al"`. Encode in that original context without inserting another
/// opening quote. The raw candidate remains the selector's identity.
pub(crate) fn format_candidates_for_range(
    candidates: Vec<Candidate>,
    input: &str,
    range: crate::completion::integrated::CompletionReplacementRange,
) -> Vec<Candidate> {
    format_range_candidates(candidates, input, range, false)
}

pub(crate) fn prepare_tab_candidates_for_range(
    candidates: Vec<Candidate>,
    input: &str,
    range: crate::completion::integrated::CompletionReplacementRange,
) -> Vec<Candidate> {
    format_range_candidates(candidates, input, range, true)
}

fn format_range_candidates(
    candidates: Vec<Candidate>,
    input: &str,
    range: crate::completion::integrated::CompletionReplacementRange,
    explicit: bool,
) -> Vec<Candidate> {
    let raw: String = input
        .chars()
        .skip(range.start)
        .take(range.end - range.start)
        .collect();
    let Some(quote) = inherited_completion_quote(input, range.start) else {
        return format_token_candidates(candidates, &raw, explicit);
    };
    let style = format!("{quote}{raw}");
    format_token_candidates(candidates, &style, explicit)
        .into_iter()
        .map(|candidate| match candidate {
            Candidate::Prepared {
                candidate,
                insertion,
            } => Candidate::Prepared {
                candidate,
                insertion: insertion
                    .strip_prefix(quote)
                    .map(str::to_string)
                    // A trailing backslash needs double quotes in doge's grammar.
                    // Close the original single quote before switching styles.
                    .unwrap_or_else(|| format!("{quote}{insertion}")),
            },
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_candidates_cannot_be_inserted_as_options() {
        use skim::SkimItem;
        for name in ["-", "-r", "--version", "-dir/", "-two words"] {
            for candidate in [
                Candidate::Path(name.into()),
                Candidate::File {
                    path: name.into(),
                    is_dir: name.ends_with('/'),
                },
            ] {
                for raw in ["", "'", "\""] {
                    let result = format_candidates_for_token(vec![candidate.clone()], Some(raw));
                    assert_eq!(result[0].get_display_name(), name);
                    assert_eq!(
                        normalize_path_token(&result[0].output()),
                        format!("./{name}")
                    );
                    assert_eq!(
                        normalize_path_token(&format_path_for_token(name, raw)),
                        format!("./{name}")
                    );
                }
            }
        }
        let option = format_candidates_for_token(vec![Candidate::Basic("--version".into())], None);
        assert_eq!(option[0].output(), "--version");
    }

    #[test]
    fn quote_style_does_not_treat_escaped_quotes_as_closing_delimiters() {
        assert_eq!(normalize_path_token(r#"'can\'"#), "can'");
        assert_eq!(format_path_for_token("can't", r#"'can\'"#), r#"'can\'t"#);
        assert_eq!(normalize_path_token(r#""a\""#), "a\"");
        assert_eq!(format_path_for_token("a\"b", r#""a\""#), r#""a\"b"#);
    }

    #[test]
    fn literal_candidates_escape_independent_of_description() {
        use skim::SkimItem;
        for value in [
            "hello world",
            "a;b",
            "*.rs",
            "[ab]",
            "x{a,b}",
            "#tag",
            "~root",
            "",
            "日本語 e\u{301}",
        ] {
            let mut outputs = Vec::new();
            for candidate in [
                Candidate::Basic(value.into()),
                Candidate::Item(value.into(), "description".into()),
            ] {
                let formatted = format_candidates_for_token(vec![candidate], None);
                let output = formatted[0].output().to_string();
                assert_eq!(formatted[0].get_display_name(), value);
                assert_eq!(normalize_path_token(&output), value);
                outputs.push(output);
            }
            assert_eq!(outputs[0], outputs[1], "{value:?}");
            if [
                "hello world",
                "a;b",
                "*.rs",
                "[ab]",
                "x{a,b}",
                "#tag",
                "~root",
                "",
            ]
            .contains(&value)
            {
                assert_ne!(outputs[0], value);
            }
        }
    }

    #[test]
    fn shell_path_token_decodes_escaped_spaces() {
        let token = ShellPathToken::from_raw(r#"/tmp/dir\ with\ space/"#);
        assert_eq!(token.normalized(), "/tmp/dir with space/");
        assert_eq!(
            token.encode("/tmp/dir with space/child"),
            r#"/tmp/dir\ with\ space/child"#
        );
    }

    #[test]
    fn shell_path_token_decodes_unclosed_quotes() {
        let token = ShellPathToken::from_raw(r#""/tmp/dir with space/"#);
        assert_eq!(token.normalized(), "/tmp/dir with space/");
        assert_eq!(
            token.encode("/tmp/dir with space/child"),
            r#""/tmp/dir with space/child"#
        );
    }

    #[test]
    fn shell_path_token_preserves_single_quote_style() {
        let token = ShellPathToken::from_raw(r#"'/tmp/dir with space/"#);
        assert_eq!(token.normalized(), "/tmp/dir with space/");
        assert_eq!(
            token.encode("/tmp/dir with space/child"),
            r#"'/tmp/dir with space/child"#
        );
    }

    #[test]
    fn normalize_path_token_decodes_supported_shell_styles() {
        assert_eq!(
            normalize_path_token(r#"/tmp/dir\ with\ space/fo"#),
            "/tmp/dir with space/fo"
        );
        assert_eq!(
            normalize_path_token(r#""/tmp/dir with space/fo"#),
            "/tmp/dir with space/fo"
        );
        assert_eq!(
            normalize_path_token(r#"'/tmp/dir with space/fo"#),
            "/tmp/dir with space/fo"
        );
        assert_eq!(
            normalize_path_token(r#""/tmp/dir with space/fo""#),
            "/tmp/dir with space/fo"
        );
    }

    #[test]
    fn format_path_for_token_encodes_single_path_with_raw_style() {
        assert_eq!(
            format_path_for_token("/tmp/dir with space/foo", r#"/tmp/dir\ with\ space/fo"#),
            r#"/tmp/dir\ with\ space/foo"#
        );
        assert_eq!(
            format_path_for_token("/tmp/dir with space/foo", r#""/tmp/dir with space/fo"#),
            r#""/tmp/dir with space/foo"#
        );
        assert_eq!(
            format_path_for_token("/tmp/dir with space/foo", r#"'/tmp/dir with space/fo"#),
            r#"'/tmp/dir with space/foo"#
        );
    }

    #[test]
    fn formatted_paths_keep_display_and_quote_style() {
        use skim::SkimItem;
        let file = Candidate::File {
            path: "/tmp/dir with space/child".into(),
            is_dir: true,
        };
        for (raw, expected) in [
            (
                r#"/tmp/dir\ with\ space/"#,
                r#"/tmp/dir\ with\ space/child"#,
            ),
            (r#""/tmp/dir with space/"#, r#""/tmp/dir with space/child"#),
            (r#"'/tmp/dir with space/"#, r#"'/tmp/dir with space/child"#),
        ] {
            let formatted = format_candidates_for_token(vec![file.clone()], Some(raw));
            assert_eq!(formatted[0].get_display_name(), file.get_display_name());
            assert_eq!(formatted[0].output(), expected);
        }
    }
}
