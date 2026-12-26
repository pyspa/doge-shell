//! Translate shell bracket expressions consistently for pathname expansion and dmv.

use std::iter::Peekable;
use std::str::Chars;

/// After a nested `[`, consume the same class syntax as globset. It consumes
/// the inner `:]` even for unknown names of up to eight lowercase letters.
/// Name lookup must not affect where the outer bracket expression ends.
pub fn take_posix_class(chars: &mut Peekable<Chars<'_>>) -> Option<String> {
    let mut end = chars.clone();
    // Only an unquoted colon opens a POSIX class. Within it, quoting
    // letters or the terminating colon does not change the class name.
    end.next_if_eq(&':')?;
    let mut name = String::new();
    loop {
        end.next_if_eq(&'\\');
        if end.next_if_eq(&':').is_some() {
            break;
        }
        if name.len() == 8 {
            return None;
        }
        let ch = end.next_if(char::is_ascii_lowercase)?;
        name.push(ch);
    }
    end.next_if_eq(&']')?;
    *chars = end;
    Some(name)
}

/// Append one regex class after consuming the opening '['. Return whether
/// any member was quoted. Byte mode also matches non-UTF-8 filenames.
pub fn push_bracket_expression(
    chars: &mut Peekable<Chars<'_>>,
    pattern: &mut String,
    bytes: bool,
) -> Result<bool, String> {
    let mut quoted_class = false;
    let negated = chars.next_if(|c| matches!(c, '!' | '^')).is_some();
    if bytes && negated {
        pattern.push_str(r"(?:(?-u:[\x80-\xFF])|");
    }
    pattern.push('[');
    if negated {
        pattern.push('^');
    }
    // An initial ']' is a class member. Keep ranges and POSIX
    // classes, escaping regex set operators such as && and ~~.
    let mut first = true;
    let mut range_end = false;
    loop {
        let member = chars.next().ok_or("unclosed bracket expression")?;
        if !first && member == ']' {
            pattern.push(']');
            if bytes && negated {
                pattern.push(')');
            }
            break;
        }
        first = false;
        if member == '['
            && !range_end
            && let Some(name) = take_posix_class(chars)
        {
            // Unknown classes contribute a literal '[' in globset.
            if matches!(
                name.as_str(),
                "alnum"
                    | "alpha"
                    | "blank"
                    | "cntrl"
                    | "digit"
                    | "graph"
                    | "lower"
                    | "print"
                    | "punct"
                    | "space"
                    | "upper"
                    | "xdigit"
            ) {
                pattern.push_str(&format!("[:{name}:]"));
            } else {
                pattern.push_str(r"\[");
            }
            continue;
        }
        let literal = if member == '\\' {
            quoted_class = true;
            chars.next().ok_or("missing class member")?
        } else {
            member
        };
        pattern.push_str(&regex::escape(&literal.to_string()));
        // Only a standalone character can start a range. Neither a named
        // class nor the end of a previous range can double as its start.
        // Thus [--9] is one range, but [0-9-[:upper:]] has a literal '-'.
        range_end = !range_end && chars.next_if_eq(&'-').is_some();
        if range_end {
            if chars.peek() == Some(&']') {
                pattern.push_str(r"\-");
                range_end = false;
            } else {
                pattern.push('-');
            }
        }
    }
    Ok(quoted_class)
}
