//! Explicit Tab inside a structured stage. Never run a producer.
use super::{CompletionReplacementRange, Repl, ReplControlFlow, apply_selection, completion};
use crate::completion::{Candidate, command_segment::char_to_byte, shell_path};
use crate::output_schema::loader;
use crate::parser::{Rule, ShellParser};
use crate::shell::struct_pipe::completion::{column_context, valid_name};
use dsh_types::output_schema::ParseMode;
use pest::Parser;

pub(super) enum Request {
    Suppressed,
    Columns {
        items: Vec<Candidate>,
        query: String,
        range: CompletionReplacementRange,
    },
}

/// None leaves ordinary shell completion in charge. Once inside a structured
/// span even an unsupported position consumes Tab.
pub(super) fn request(
    source: &str,
    cursor: usize,
    prefix_bytes: usize,
    repl: &Repl<'_>,
) -> Option<Request> {
    if !source.contains('|') {
        return None;
    }
    let cursor = char_to_byte(source, cursor);
    let scan = ShellParser::parse(Rule::completion_scan, source)
        .ok()?
        .next()?;
    let mut argv = Vec::new();
    let mut simple = true;
    for pair in scan.into_inner() {
        let span = pair.as_span();
        if span.start() > cursor {
            break;
        }
        match pair.as_rule() {
            Rule::completion_word if simple => {
                let raw = pair.as_str();
                if !shell_path::is_literal_path_word(raw, None) || raw.starts_with('~') {
                    simple = false;
                } else {
                    argv.push(shell_path::decode_literal_word(raw));
                }
            }
            Rule::line_continuation => {}
            Rule::completion_struct if cursor <= span.end() => {
                if !simple
                    || argv.is_empty()
                    || repl
                        .shell
                        .environment
                        .read()
                        .variable_state
                        .alias
                        .contains_key(&argv[0])
                {
                    return Some(Request::Suppressed);
                }
                let dsl = pair
                    .into_inner()
                    .find(|p| p.as_rule() == Rule::struct_pipe_dsl);
                let request = dsl.and_then(|dsl| {
                    let start = dsl.as_span().start();
                    columns(&argv, source, prefix_bytes, start, dsl.as_str(), cursor)
                });
                return Some(request.unwrap_or(Request::Suppressed));
            }
            _ => simple = false,
        }
    }
    None
}

fn columns(
    argv: &[String],
    source: &str,
    prefix: usize,
    start: usize,
    dsl: &str,
    cursor: usize,
) -> Option<Request> {
    let offset = cursor.checked_sub(start)?;
    let before = dsl.get(..offset)?;
    let after = dsl.get(offset..)?;
    let spec = loader::cached_database()?.lookup(argv)?;
    if spec
        .prefer
        .as_ref()
        .is_some_and(|prefer| prefer.parse != ParseMode::Text)
    {
        return None;
    }
    let (before, available) = column_context(before, &spec.text.as_ref()?.columns)?;
    let split = before.rfind(char::is_whitespace)?;
    let mut words = before[..split].split_whitespace();
    let stage = words.next()?.to_ascii_lowercase();
    match stage.as_str() {
        "where" | "pick" | "sort" | "distinct" | "rename" | "group-by" | "count-by"
            if words.next().is_none() => {}
        "select" if words.all(valid_name) => {}
        _ => return None,
    }
    let typed = before[split..].trim_start();
    let query = if stage == "sort" {
        typed.strip_prefix('-').unwrap_or(typed)
    } else {
        typed
    };
    let suffix = &after[..after
        .find(|c: char| c.is_whitespace() || c == '|')
        .unwrap_or(after.len())];
    if (!query.is_empty() && !valid_name(query)) || (!suffix.is_empty() && !valid_name(suffix)) {
        return None;
    }
    let from = cursor - query.len();
    let to = cursor + suffix.len();
    let range = CompletionReplacementRange {
        start: source.get(prefix..from)?.chars().count(),
        end: source.get(prefix..to)?.chars().count(),
    };
    let items = available
        .into_iter()
        .filter(|col| {
            valid_name(&col.name)
                && col
                    .name
                    .get(..query.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(query))
        })
        .map(|col| {
            Candidate::Item(
                col.name,
                format!("{:?}", col.column_type).to_ascii_lowercase(),
            )
        })
        .collect::<Vec<_>>();
    (!items.is_empty()).then(|| Request::Columns {
        items,
        query: query.to_owned(),
        range,
    })
}

pub(super) fn complete(repl: &mut Repl<'_>, request: Request) -> ReplControlFlow {
    let Request::Columns {
        items,
        query,
        range,
    } = request
    else {
        return ReplControlFlow::Continue;
    };
    let _pause =
        crate::repl::status_line::StatusLinePause::new(repl.terminal_ui.status_line.clone());
    let input = repl.input.as_str().to_owned();
    let cursor = repl.input.cursor();
    let selection = completion::select_completion_items_with_framework(
        items,
        Some(&query),
        &repl.terminal_ui.prompt_mark_cache,
        &input,
        completion::CompletionConfig::default(),
        completion::default_completion_framework(),
    );
    apply_selection(repl, &input, cursor, selection, move |text| (range, text))
        .unwrap_or(ReplControlFlow::Continue)
}
