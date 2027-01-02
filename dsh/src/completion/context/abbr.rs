//! The operand under the cursor in the builtin's abbreviated argv grammar.
use super::ContextCorrector;
use crate::completion::parser::{CompletionContext, ParsedCommandLine};
use crate::completion::shell_path::decode_literal_word;

pub(crate) enum AbbrOperand {
    Name(Option<String>),
    Options {
        scope_only: bool,
        global_names: bool,
    },
    Blocked,
    Free,
}

pub(crate) fn abbr_operand(parsed: &ParsedCommandLine) -> Option<AbbrOperand> {
    if parsed.command != "abbr"
        || parsed.completion_context == CompletionContext::Command
        || parsed
            .source
            .as_ref()
            .is_some_and(|source| source.suppressed || source.cursor_follows_redirect())
    {
        return None;
    }

    let mut args = ContextCorrector::argv_before_cursor(parsed).map(decode_literal_word);
    let word = abbr_query(parsed);
    let Some(operation) = args.next() else {
        return Some(if word.starts_with('-') {
            AbbrOperand::Options {
                scope_only: false,
                global_names: true,
            }
        } else {
            AbbrOperand::Name(None)
        });
    };

    let erase = matches!(operation.as_str(), "-e" | "--erase");
    if !erase && !matches!(operation.as_str(), "-a" | "--add") {
        return Some(AbbrOperand::Blocked);
    }

    match args.next().as_deref() {
        None if !erase && word.starts_with("--command=") => Some(AbbrOperand::Blocked),
        None if !word.is_empty() && "--command".starts_with(&word) && word.starts_with('-') => {
            Some(AbbrOperand::Options {
                scope_only: true,
                global_names: erase,
            })
        }
        None => Some(if erase {
            AbbrOperand::Name(None)
        } else {
            AbbrOperand::Free
        }),
        Some("--command") => {
            let scope = args.next()?;
            if erase {
                Some(if args.next().is_none() {
                    AbbrOperand::Name(Some(scope))
                } else {
                    AbbrOperand::Blocked
                })
            } else {
                Some(AbbrOperand::Free)
            }
        }
        Some(_) => Some(if erase {
            AbbrOperand::Blocked
        } else {
            AbbrOperand::Free
        }),
    }
}

pub(crate) fn correct_abbr_operand(parsed: &mut ParsedCommandLine) {
    if matches!(abbr_operand(parsed), Some(AbbrOperand::Free)) {
        // Once the abbreviation name has been entered, option-looking
        // words are tokens in the expansion, including a literal --command.
        parsed.current_token = current_word_prefix(parsed).to_owned();
        parsed.completion_context = CompletionContext::Argument {
            arg_index: 0,
            arg_type: None,
        };
    }
}

pub(crate) fn abbr_query(parsed: &ParsedCommandLine) -> String {
    decode_literal_word(current_word_prefix(parsed))
}

fn current_word_prefix(parsed: &ParsedCommandLine) -> &str {
    let Some(source) = &parsed.source else {
        return &parsed.current_token;
    };
    let Some(word) = source.words.get(source.cursor_word) else {
        return "";
    };
    let end = source.cursor.clamp(word.byte_start, word.byte_end);
    &source.input[word.byte_start..end]
}
