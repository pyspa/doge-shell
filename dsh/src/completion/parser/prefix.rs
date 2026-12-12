//! Locate argv0 without discarding source words. Prefix syntax is recognized
//! literally, following assign_name/assignment and redirect in shell.pest; no
//! value, expansion or substitution is evaluated by completion.
use super::*;

pub(super) fn command_word(source: &str, spans: &[ShellTokenSpan]) -> (usize, bool) {
    let mut index = 0;
    while let Some(word) = spans.get(index) {
        // Only a redirect can immediately follow a prefix without whitespace.
        let redirect = CommandLineParser::is_redirect_operator(&word.raw);
        if !redirect
            && index > 0
            && word.byte_start == spans[index - 1].byte_end
            && !word.raw.is_empty()
        {
            return (index, true);
        }
        if redirect {
            if let Some(target) = spans.get(index + 1)
                && (CommandLineParser::is_redirect_operator(&target.raw)
                    || (CommandLineParser::is_descriptor_redirect(&word.raw)
                        && !target.raw.is_empty()
                        && !valid_descriptor_target(source, word, target)))
            {
                return (index, true);
            }
            index += 2;
        } else if is_assignment_word(&word.raw) {
            index += 1;
        } else {
            break;
        }
    }
    (index.min(spans.len()), false)
}

fn valid_descriptor_target(
    source: &str,
    operator: &ShellTokenSpan,
    target: &ShellTokenSpan,
) -> bool {
    let gap = &source[operator.byte_end..target.byte_start];
    let value = crate::parser::check::join_continued_lines(&target.raw);
    gap.trim_start_matches("\\\n").is_empty()
        && (value == "-" || value.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_assignment_word(raw: &str) -> bool {
    raw.split_once('=').is_some_and(|(name, _)| {
        let name = crate::parser::check::join_continued_lines(name);
        !name.is_empty()
            && name.chars().enumerate().all(|(index, ch)| {
                ch == '_' || ch.is_ascii_alphabetic() || (index > 0 && ch.is_ascii_digit())
            })
    })
}

/// Use the parser's command-word boundary, skipping redirects together with
/// their targets even when a target happens to look like an assignment.
pub(in crate::completion) fn assignment_words(
    source: &crate::completion::command_segment::CommandSource,
) -> impl Iterator<Item = (&str, &str)> {
    let mut words = source.words[..source.command_word].iter();
    std::iter::from_fn(move || {
        loop {
            let raw = &words.next()?.raw;
            if CommandLineParser::is_redirect_operator(raw) {
                words.next();
            } else if let Some((name, _)) = raw.split_once('=') {
                return Some((name, raw.as_str()));
            }
        }
    })
}
