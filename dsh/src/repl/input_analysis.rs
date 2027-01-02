use super::Repl;
use crate::completion::shell_token::{self, SeparatorMode};
use crate::completion::{self as completion_lib};
use crate::input::ColorType;
use crate::parser::{self, Rule, ShellParser};
use crate::terminal::renderer::TerminalRenderer;
use anyhow::Result;
use pest::Parser;

/// Syntax highlighting and execution status for the editable input.
pub(crate) struct InputAnalysis {
    pub(crate) color_ranges: Option<Vec<(usize, usize, ColorType)>>,
    pub(crate) can_execute: bool,
}

pub(crate) fn analyze_input(repl: &Repl<'_>, input: &str) -> InputAnalysis {
    if crate::ai_task_input::chat_prompt(input).is_some() {
        return InputAnalysis {
            color_ranges: None,
            can_execute: true,
        };
    }

    if let Some(words) = completion_lib::command_segment::plain_word_ranges(input) {
        let tokens = words
            .enumerate()
            .map(|(index, range)| parser::HighlightToken {
                start: range.start,
                end: range.end,
                kind: if index == 0 {
                    parser::HighlightKind::Command
                } else {
                    parser::HighlightKind::Argument
                },
            })
            .collect();
        let (mut ranges, can_execute) = super::render::highlight_result_to_ranges(
            repl,
            parser::HighlightResult {
                tokens,
                error: None,
            },
            input,
        );
        apply_cached_path_highlighting(input, &mut ranges);
        return InputAnalysis {
            color_ranges: Some(ranges),
            can_execute,
        };
    }
    analyze_with_grammar(repl, input)
}

fn analyze_with_grammar(repl: &Repl<'_>, input: &str) -> InputAnalysis {
    match ShellParser::parse(Rule::commands, input) {
        Ok(pairs) => {
            let consumed = pairs.clone().next().map(|pair| pair.as_span().end());
            let (mut color_ranges, can_execute) =
                repl.compute_color_ranges_from_pairs(pairs, input);

            apply_cached_path_highlighting(input, &mut color_ranges);
            append_cached_tail_path_highlighting(input, &mut color_ranges);
            append_unparsed_tail_highlighting(input, consumed, &mut color_ranges);

            InputAnalysis {
                color_ranges: Some(color_ranges),
                can_execute,
            }
        }
        Err(err) => {
            // Whitespace alone is not a command: execution maps it to an
            // empty plan, so there is nothing to mark as an error either.
            if input.trim().is_empty() {
                return InputAnalysis {
                    color_ranges: Some(Vec::new()),
                    can_execute: false,
                };
            }
            // Parsing failed, highlight the error
            let mut ranges = Vec::new();
            if let Some(range) = cached_tail_argument_path_range(input) {
                ranges.push(range);
            } else if let Some(token) = parser::highlight_error_token(input, err.location) {
                ranges.push((token.start, token.end, ColorType::Error));
            }
            InputAnalysis {
                color_ranges: Some(ranges),
                can_execute: false,
            }
        }
    }
}

fn apply_cached_path_highlighting(input: &str, color_ranges: &mut [(usize, usize, ColorType)]) {
    let paths = completion_lib::path::HighlightPaths::default();
    for (start, end, kind) in color_ranges.iter_mut() {
        if is_path_like_argument_color(*kind) && paths.contains(&input[*start..*end]) {
            *kind = ColorType::ValidPath;
        }
    }
}

fn cached_tail_argument_path_range(input: &str) -> Option<(usize, usize, ColorType)> {
    let cursor = input.chars().count();
    let token = shell_token::token_at_char_cursor(input, cursor, SeparatorMode::CompletionRange)?;
    if input[..token.byte_start].trim().is_empty() {
        return None;
    }
    if completion_lib::is_path_cached_for_shell_token(&token.raw) {
        Some((token.byte_start, token.byte_end, ColorType::ValidPath))
    } else {
        None
    }
}

fn append_cached_tail_path_highlighting(
    input: &str,
    color_ranges: &mut Vec<(usize, usize, ColorType)>,
) {
    let Some((start, end, kind)) = cached_tail_argument_path_range(input) else {
        return;
    };
    if color_ranges
        .iter()
        .any(|(range_start, range_end, _)| ranges_overlap(start, end, *range_start, *range_end))
    {
        return;
    }

    color_ranges.push((start, end, kind));
    color_ranges.sort_by_key(|(start, _, _)| *start);
}

/// Mark input the grammar did not consume.
///
/// `Rule::commands` returns a partial match rather than failing, so without
/// this the dropped tail looks like ordinary text right up until execution
/// rejects the whole line as a syntax error. Colouring it is the earliest
/// point the user can notice.
fn append_unparsed_tail_highlighting(
    input: &str,
    consumed: Option<usize>,
    color_ranges: &mut Vec<(usize, usize, ColorType)>,
) {
    let Some(consumed) = consumed else {
        return;
    };
    if parser::unparsed_tail(input, consumed).is_none() {
        return;
    }
    // The same rounding the guard applied: the renderer slices `input` with
    // this index, and a byte offset inside a character panics.
    let consumed = parser::unparsed_tail_start(input, consumed);
    // `write_colored_ranges_to` walks a sorted, non-overlapping partition, so
    // never push a range that collides with one already there.
    if color_ranges
        .iter()
        .any(|(start, end, _)| ranges_overlap(consumed, input.len(), *start, *end))
    {
        return;
    }

    color_ranges.push((consumed, input.len(), ColorType::Error));
    color_ranges.sort_by_key(|(start, _, _)| *start);
}

fn ranges_overlap(
    left_start: usize,
    left_end: usize,
    right_start: usize,
    right_end: usize,
) -> bool {
    left_start < right_end && right_start < left_end
}

fn is_path_like_argument_color(kind: ColorType) -> bool {
    matches!(
        kind,
        ColorType::Argument | ColorType::SingleQuote | ColorType::DoubleQuote
    )
}

use std::collections::HashMap;

/// Cache for command validity checks during syntax highlighting
pub(crate) struct CommandValidityCache {
    cache: HashMap<String, bool>,
}

impl CommandValidityCache {
    pub(crate) fn new() -> Self {
        Self {
            cache: HashMap::with_capacity(8),
        }
    }

    pub(crate) fn is_valid(&mut self, repl: &Repl<'_>, word: &str) -> bool {
        if let Some(&result) = self.cache.get(word) {
            return result;
        }
        let result = command_is_valid(repl, word);
        self.cache.insert(word.to_string(), result);
        result
    }
}

/// Check whether the given word is a valid (known) command.
///
/// This looks up the word against:
/// 1. PATH executables (via environment lookup)
/// 2. Shell aliases
/// 3. Built-in commands
/// 4. Lisp exports
pub(crate) fn command_is_valid(repl: &Repl<'_>, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }

    {
        let env = repl.shell.environment.read();
        if env.lookup(word).is_some() {
            return true;
        }

        if env.variable_state.alias.contains_key(word) {
            return true;
        }
    }

    if dsh_builtin::is_builtin(word) {
        return true;
    }

    repl.shell.lisp_engine.borrow().is_export(word)
}

/// Toggle the `sudo` prefix on the current input line.
///
/// If the input starts with `sudo `, remove it. Otherwise, prepend `sudo `.
pub(crate) async fn toggle_sudo(repl: &mut Repl<'_>) -> Result<()> {
    let mut input = repl.input.as_str().to_string();
    if input.starts_with("sudo ") {
        input = input[5..].to_string();
    } else {
        input.insert_str(0, "sudo ");
    }
    repl.input.reset(input);
    let mut renderer = TerminalRenderer::new();
    repl.print_input(&mut renderer, true, true);
    renderer.flush().ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::Environment;
    use crate::shell::Shell;

    fn new_repl(shell: &mut Shell) -> Repl<'_> {
        Repl::new(shell)
    }

    #[tokio::test]
    async fn literal_highlighting_agrees_with_the_execution_grammar() {
        let mut shell = Shell::new(Environment::new_synthetic());
        let repl = new_repl(&mut shell);
        for input in [
            "",
            "  ",
            "echo",
            " echo  a -n  ",
            "git status --short",
            "cd ../a-b/c_2",
            "12\t3 ./a  0",
            "/bin/echo --",
        ] {
            let actual = analyze_input(&repl, input);
            let expected = analyze_with_grammar(&repl, input);
            assert_eq!(actual.color_ranges, expected.color_ranges, "{input:?}");
            assert_eq!(actual.can_execute, expected.can_execute, "{input:?}");
        }
    }

    fn cache_spaced_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("dir with space");
        std::fs::create_dir(&spaced).unwrap();
        std::fs::File::create(spaced.join("foo.txt")).unwrap();
        completion_lib::path_completion_path_sync(spaced.clone()).unwrap();
        (dir, spaced)
    }

    fn range_with_text<'a>(
        analysis: &'a InputAnalysis,
        input: &'a str,
        raw: &str,
    ) -> Option<(usize, usize, ColorType)> {
        analysis
            .color_ranges
            .as_ref()?
            .iter()
            .copied()
            .find(|(start, end, _)| &input[*start..*end] == raw)
    }

    /// Colour ranges are consumed by `write_colored_ranges_to`, which walks a
    /// sorted, non-overlapping partition and slices `input[start..end]`. A
    /// range that breaks either property corrupts the rendered line, so these
    /// pin both.
    #[test]
    fn unparsed_tail_is_marked_as_an_error_range() {
        let input = "echo a )";
        let mut ranges = vec![(0, 4, ColorType::CommandExists)];
        append_unparsed_tail_highlighting(input, Some(7), &mut ranges);

        assert_eq!(ranges.last(), Some(&(7, input.len(), ColorType::Error)));
    }

    #[test]
    fn fully_consumed_input_gets_no_error_range() {
        let input = "echo hello";
        let mut ranges = vec![(0, 4, ColorType::CommandExists)];
        append_unparsed_tail_highlighting(input, Some(input.len()), &mut ranges);

        assert_eq!(ranges.len(), 1);
    }

    #[test]
    fn unparsed_tail_never_overlaps_an_existing_range() {
        let input = "echo a )";
        // A tail-path heuristic already claimed the region.
        let mut ranges = vec![(5, input.len(), ColorType::ValidPath)];
        append_unparsed_tail_highlighting(input, Some(7), &mut ranges);

        assert_eq!(ranges, vec![(5, input.len(), ColorType::ValidPath)]);
    }

    #[test]
    fn unparsed_tail_ranges_stay_sorted() {
        let input = "echo a )";
        let mut ranges = vec![
            (5, 6, ColorType::Argument),
            (0, 4, ColorType::CommandExists),
        ];
        append_unparsed_tail_highlighting(input, Some(7), &mut ranges);

        assert!(ranges.windows(2).all(|w| w[0].0 <= w[1].0));
    }

    #[tokio::test]
    async fn argument_path_suggestion_preserves_escaped_token_style() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("dir with space");
        std::fs::create_dir(&spaced).unwrap();
        std::fs::File::create(spaced.join("foo.txt")).unwrap();

        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let input = format!("ls {}/dir\\ with\\ space/fo", dir.path().display());
        let expected = format!("ls {}/dir\\ with\\ space/foo.txt", dir.path().display());
        repl.input.reset(input.clone());

        repl.print_input(&mut Vec::new(), false, true);
        assert_eq!(repl.input.completion.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn command_path_suggestion_preserves_escaped_token_style() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("dir with space");
        std::fs::create_dir(&spaced).unwrap();
        std::fs::create_dir(spaced.join("foodir")).unwrap();

        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let input = format!("{}/dir\\ with\\ space/fo", dir.path().display());
        let expected = format!("{}/dir\\ with\\ space/foodir/", dir.path().display());
        repl.input.reset(input.clone());

        repl.print_input(&mut Vec::new(), false, true);
        assert_eq!(repl.input.completion.as_deref(), Some(expected.as_str()));
    }

    #[tokio::test]
    async fn valid_path_highlighting_decodes_escaped_argument_token() {
        let (dir, _) = cache_spaced_file();
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let raw = format!("{}/dir\\ with\\ space/foo.txt", dir.path().display());
        let input = format!("ls {raw}");
        repl.input.reset(input.clone());

        let analysis = analyze_input(&repl, &input);
        let range = range_with_text(&analysis, &input, &raw).unwrap();

        assert!(matches!(range.2, ColorType::ValidPath));
    }

    #[tokio::test]
    async fn valid_path_highlighting_decodes_quoted_argument_token() {
        let (dir, _) = cache_spaced_file();
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let raw = format!("\"{}/dir with space/foo.txt\"", dir.path().display());
        let input = format!("ls {raw}");
        repl.input.reset(input.clone());

        let analysis = analyze_input(&repl, &input);
        let range = range_with_text(&analysis, &input, &raw).unwrap();

        assert!(matches!(range.2, ColorType::ValidPath));
    }

    #[tokio::test]
    async fn valid_path_highlighting_decodes_unclosed_quoted_argument_token() {
        let (dir, _) = cache_spaced_file();
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let raw = format!("\"{}/dir with space/foo.txt", dir.path().display());
        let input = format!("ls {raw}");
        repl.input.reset(input.clone());

        assert!(completion_lib::is_path_cached_for_shell_token(&raw));
        let analysis = analyze_input(&repl, &input);
        let range = range_with_text(&analysis, &input, &raw).unwrap();

        assert!(matches!(range.2, ColorType::ValidPath));
    }

    #[tokio::test]
    async fn valid_path_highlighting_leaves_non_path_argument_unchanged() {
        let environment = Environment::new();
        let mut shell = Shell::new(environment);
        let mut repl = new_repl(&mut shell);

        let raw = "not-a-cached-path";
        let input = format!("ls {raw}");
        repl.input.reset(input.clone());

        let analysis = analyze_input(&repl, &input);
        let range = range_with_text(&analysis, &input, raw).unwrap();

        assert!(matches!(range.2, ColorType::Argument));
    }
}
