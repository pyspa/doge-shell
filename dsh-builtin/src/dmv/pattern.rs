//! Compile a dmv pattern for file selection and replacement captures.
use dsh_types::shell_glob::push_bracket_expression;
use regex::Regex;

pub(super) fn parse_pattern(pattern: &str) -> Result<Regex, String> {
    let body = glob_to_regex(pattern)?;
    // A newline is an ordinary filename character for both * and **.
    regex::RegexBuilder::new(&format!("^{body}$"))
        .dot_matches_new_line(true)
        .build()
        .map_err(|e| format!("Invalid pattern: {e}"))
}

pub(super) fn glob_to_regex(glob: &str) -> Result<String, String> {
    let mut regex = String::new();
    let rest = if let Some(rest) = glob.strip_prefix("(**/)") {
        // A root-level match captures the empty prefix.
        regex.push_str("((?:.*/)?)");
        rest
    } else {
        glob
    };
    let mut chars = rest.chars().peekable();
    let mut depth = 0;
    while let Some(ch) = chars.next() {
        match ch {
            // Only the outer parentheses form a capture. Nested pairs are
            // literal filename characters, as in the original glob syntax.
            '(' => {
                if depth > 0 {
                    regex.push('\\');
                }
                regex.push('(');
                depth += 1;
            }
            ')' => {
                if depth == 0 {
                    return Err("Unmatched parentheses in pattern".to_string());
                }
                depth -= 1;
                if depth > 0 {
                    regex.push('\\');
                }
                regex.push(')');
            }
            '*' if chars.next_if_eq(&'*').is_some() => regex.push_str(".*"),
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            '[' => {
                push_bracket_expression(&mut chars, &mut regex, false)?;
            }
            _ => regex.push_str(&regex::escape(&ch.to_string())),
        }
    }
    if depth != 0 {
        return Err("Unmatched parentheses in pattern".to_string());
    }
    Ok(regex)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_boundaries_are_independent_of_capture_boundaries() {
        for (class, included, excluded) in [
            ("[!a]", "日", "a"),
            ("[!)]", "(", ")"),
            ("[!]]", "!", "]"),
            ("[![]", "x", "["),
            ("[!a&&b]", "x", "&"),
            ("[!a~~b]", "x", "~"),
            (r"[!\d]", "3", "d"),
            ("[![:digit:]]", "a", "1"),
            ("[--9]", "1", "z"),
            ("[a!]", "!", "b"),
            ("[^x]", "y", "x"),
        ] {
            let regex = parse_pattern(&format!("{class}({class})")).unwrap();
            let word = included.repeat(2);
            assert_eq!(&regex.captures(&word).unwrap()[1], included);
            assert!(!regex.is_match(&format!("{included}{excluded}")));
            assert!(!regex.is_match(&format!("{excluded}{included}")));
        }
        assert!(parse_pattern("([!a)").is_err());
    }

    #[test]
    fn named_letter_classes_select_unicode_names() {
        let alpha = parse_pattern("[[:alpha:]]").unwrap();
        let alnum = parse_pattern("[[:alnum:]]").unwrap();
        assert!(alpha.is_match("あ"));
        assert!(alnum.is_match("あ"));
        assert!(alnum.is_match("3"));
        assert!(!alpha.is_match("3"));
        assert!(parse_pattern("[[:lower:]]").unwrap().is_match("é"));
        assert!(parse_pattern("[[:upper:]]").unwrap().is_match("É"));
    }

    #[test]
    fn nested_parentheses_are_literal_inside_a_capture() {
        let regex = parse_pattern("(*)-(a(b)c)").unwrap();
        let captures = regex.captures("name-a(b)c").unwrap();
        assert_eq!(&captures[1], "name");
        assert_eq!(&captures[2], "a(b)c");
    }
}
