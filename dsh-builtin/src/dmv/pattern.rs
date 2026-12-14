//! Compile a dmv pattern for file selection and replacement captures.
use super::glob_to_regex;
use regex::Regex;

pub(super) fn parse_pattern(pattern: &str) -> Result<(String, Regex), String> {
    let mut glob_pattern = String::new();
    let mut regex_pattern = String::from("^");
    let mut chars = pattern.chars().peekable();
    let mut _capture_count = 0;

    while let Some(ch) = chars.next() {
        match ch {
            '(' => {
                // Start of capture group
                _capture_count += 1;
                glob_pattern.push('*');
                regex_pattern.push('(');

                // Find the matching closing parenthesis
                let mut paren_count = 1;
                let mut capture_content = String::new();

                for inner_ch in chars.by_ref() {
                    if inner_ch == '(' {
                        paren_count += 1;
                    } else if inner_ch == ')' {
                        paren_count -= 1;
                        if paren_count == 0 {
                            break;
                        }
                    }
                    capture_content.push(inner_ch);
                }

                if paren_count != 0 {
                    return Err("Unmatched parentheses in pattern".to_string());
                }

                // Convert glob pattern inside parentheses to regex
                let inner_regex = if capture_content == "**/" && regex_pattern == "^(" {
                    // The prefix capture is empty for a match in the working directory.
                    "(?:.*/)?".to_string()
                } else {
                    glob_to_regex(&capture_content)?
                };
                regex_pattern.push_str(&inner_regex);
                regex_pattern.push(')');
            }
            '*' => {
                if chars.peek() == Some(&'*') {
                    chars.next(); // consume second *
                    glob_pattern.push_str("**");
                    regex_pattern.push_str(".*");
                } else {
                    glob_pattern.push('*');
                    regex_pattern.push_str("[^/]*");
                }
            }
            '?' => {
                glob_pattern.push('?');
                regex_pattern.push_str("[^/]");
            }
            '[' => {
                glob_pattern.push('[');
                regex_pattern.push('[');

                // Copy character class
                for class_ch in chars.by_ref() {
                    glob_pattern.push(class_ch);
                    regex_pattern.push(class_ch);
                    if class_ch == ']' {
                        break;
                    }
                }
            }
            '.' | '^' | '$' | '+' | '{' | '}' | '|' | '\\' => {
                // Escape regex special characters
                glob_pattern.push(ch);
                regex_pattern.push('\\');
                regex_pattern.push(ch);
            }
            _ => {
                glob_pattern.push(ch);
                regex_pattern.push(ch);
            }
        }
    }

    regex_pattern.push('$');

    // A newline is an ordinary filename character for both * and **.
    let regex = regex::RegexBuilder::new(&regex_pattern)
        .dot_matches_new_line(true)
        .build()
        .map_err(|e| format!("Invalid pattern: {e}"))?;

    Ok((glob_pattern, regex))
}
