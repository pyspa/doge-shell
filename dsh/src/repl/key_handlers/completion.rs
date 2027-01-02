//! Completion key handling, including logical command context across prompts.
use crate::ai_task_input::{TabAction, tab_action};
use crate::completion;
use crate::completion::integrated::{
    CompletionDisposition, CompletionReplacementRange, CompletionResult,
};
use crate::input::Input;
use crate::lisp::completion as lisp_completion;
use crate::repl::Repl;
use crate::repl::state::{ReplControlFlow, SuggestionAcceptMode};
use crate::terminal::renderer::TerminalRenderer;
use anyhow::Result;
use tracing::debug;

mod columns;
mod details;
pub(crate) use details::inspect_suggestion;

#[cfg(test)]
#[path = "completion_ai_tests.rs"]
mod ai_tests;

#[cfg(test)]
#[path = "completion_cold_tests.rs"]
mod cold_tests;

#[cfg(test)]
#[path = "completion_multiline_tests.rs"]
mod multiline_tests;

pub(crate) fn handle_accept_suggestion_word(repl: &mut Repl<'_>) -> bool {
    if repl.accept_suggestion(SuggestionAcceptMode::Word) {
        return true; // reset_completion = true
    }
    false
}

pub(crate) fn handle_accept_suggestion_full(repl: &mut Repl<'_>) -> bool {
    if repl.input.is_empty()
        && repl
            .ai_ui
            .auto_fix_suggestion
            .as_ref()
            .is_some_and(|fix| fix.has_fix())
    {
        if let Some(fix) = repl.ai_ui.auto_fix_suggestion.take() {
            repl.input.reset(fix.replacement);
            repl.ai_ui.suggestion_manager.clear();
            return true; // reset_completion = true
        }
    } else if repl.accept_active_suggestion() {
        repl.completion_ui.completion.clear();
        return true; // reset_completion = true
    }
    false
}

pub(crate) fn handle_rotate_suggestion_forward(repl: &mut Repl<'_>) -> bool {
    if repl.ai_ui.suggestion_manager.rotate(1) {
        return false; // reset_completion = false
    }
    false
}

pub(crate) fn handle_rotate_suggestion_backward(repl: &mut Repl<'_>) -> bool {
    if repl.ai_ui.suggestion_manager.rotate(-1) {
        return false; // reset_completion = false
    }
    false
}

pub(crate) fn handle_accept_completion(repl: &mut Repl<'_>) {
    repl.completion_ui.path_feedback.clear();
    repl.accept_active_suggestion();
    repl.completion_ui.completion.clear();
}

pub(crate) fn handle_cancel_completion(repl: &mut Repl<'_>) {
    repl.completion_ui.path_feedback.clear();
    repl.completion_ui.completion.clear();
    repl.completion_ui.dismissed_suggestion_revision = Some(repl.input.edit_revision());
    repl.input.completion = None;
    repl.ai_ui.suggestion_manager.clear();
    repl.ai_ui.forced_suggestion_revision = None;
}

// A cancelled wait is a handled Tab action: retain the query and do not open
// ordinary completion. Only a completed request can replace the input.
fn apply_ai_completion(repl: &mut Repl<'_>, expanded: Option<String>, pipe_marker: Option<usize>) {
    let Some(expanded) = expanded else { return };
    // If the marker is on an earlier prompt, restore the logical input to
    // the editor before replacing it so one Undo recovers the entire query.
    let prefix_len = repl.state.multiline_buffer.len();
    let local_marker = if prefix_len > 0 && pipe_marker.is_none_or(|idx| idx < prefix_len) {
        repl.input
            .prepend_continuation(&repl.state.multiline_buffer);
        repl.state.multiline_buffer.clear();
        let mark = repl.terminal_ui.prompt.read().mark.clone();
        repl.terminal_ui.prompt_mark_width = crate::input::display_width(&mark);
        repl.terminal_ui.prompt_mark_cache = mark;
        pipe_marker
    } else {
        pipe_marker.map(|idx| idx - prefix_len)
    };
    let replacement = match local_marker {
        Some(idx) => format!("{}| {expanded}", &repl.input.as_str()[..idx]),
        None => expanded,
    };
    repl.input.reset(replacement);
    repl.completion_ui.completion.clear();
}

/// None leaves the current editor display intact. Redrawing a literal prompt
/// with fresh suggestions would itself invoke completion providers.
pub(crate) async fn handle_trigger_completion(
    repl: &mut Repl<'_>,
) -> Result<Option<ReplControlFlow>> {
    repl.completion_ui.path_feedback.clear();
    repl.completion_ui
        .integrated_completion
        .runtime()
        .take_path_request();
    let prefix = &repl.state.multiline_buffer;
    let prefix_bytes = prefix.len();
    let prefix_chars = prefix.chars().count();
    let source = repl.state.logical_input(repl.input.as_str());
    let cursor = prefix_chars + repl.input.cursor();
    let symbols = lisp_completion::request(
        &repl.shell.lisp_engine.borrow(),
        &source,
        cursor,
        prefix_chars,
        lisp_completion::Mode::Prompt,
    );
    if let Some(lisp_completion::Request {
        items,
        query,
        range,
    }) = symbols
    {
        if items.is_empty() {
            return Ok(None);
        }
        return Ok(Some(complete_candidates(repl, items, &query, range)));
    }
    let (expanded, marker, label) = match tab_action(&source, cursor) {
        TabAction::Shell => {
            if let Some(request) = columns::request(&source, cursor, prefix_bytes, repl) {
                if prefix_bytes != 0 && matches!(request, columns::Request::Suppressed) {
                    return Ok(None);
                }
                return Ok(Some(columns::complete(repl, request)));
            }
            let Some(lexical_range) = completion::integrated::editable_token_range_at_cursor(
                &source,
                cursor,
                prefix_chars,
            ) else {
                return Ok((prefix_bytes == 0).then_some(ReplControlFlow::Continue));
            };
            let source = source.into_owned();
            repl.completion_ui.dismissed_suggestion_revision = None;
            return complete_shell_input(repl, &source, prefix_bytes, cursor, lexical_range)
                .await
                .map(Some);
        }
        TabAction::Literal => return Ok(None),
        TabAction::Generate(query) => (
            repl.run_generative_command(query).await,
            None,
            "generated command",
        ),
        TabAction::ExpandPipe { marker, query } => (
            repl.expand_smart_pipe(query).await,
            Some(marker),
            "smart pipe",
        ),
    };
    match expanded {
        Ok(expanded) => apply_ai_completion(repl, expanded, marker),
        Err(error) => notify_ai_failure(repl, label, &error),
    }
    Ok(Some(ReplControlFlow::Continue))
}

/// Insert a literal name at the editable range without shell word escaping.
fn complete_candidates(
    repl: &mut Repl<'_>,
    items: Vec<completion::Candidate>,
    query: &str,
    range: CompletionReplacementRange,
) -> ReplControlFlow {
    let _pause =
        crate::repl::status_line::StatusLinePause::new(repl.terminal_ui.status_line.clone());
    let input = repl.input.as_str().to_owned();
    let cursor = repl.input.cursor();
    let selection = completion::select_completion_items(
        items,
        Some(query),
        &repl.terminal_ui.prompt_mark_cache,
        &input,
        completion::default_completion_framework(),
    );
    apply_selection(repl, &input, cursor, selection, move |text| (range, text))
        .unwrap_or(ReplControlFlow::Continue)
}

async fn complete_shell_input(
    repl: &mut Repl<'_>,
    source: &str,
    prefix_bytes: usize,
    cursor: usize,
    lexical_range: CompletionReplacementRange,
) -> Result<ReplControlFlow> {
    let runtime = repl.completion_ui.integrated_completion.runtime();
    // Provider coordinates refer to the logical command. Selection, feedback
    // and edits use the snapshot of the line still open in the editor.
    let input_text = &source[prefix_bytes..];
    let expected_cursor = repl.input.cursor();
    let prefix_chars = cursor - expected_cursor;

    // The inline grid measures the terminal and draws at its bottom edge, so
    // the reserved status row has to come back first.
    let _status_pause =
        crate::repl::status_line::StatusLinePause::new(repl.terminal_ui.status_line.clone());

    let prompt_text = repl.terminal_ui.prompt_mark_cache.clone();

    use completion::command_segment::{CompletionScope, char_to_byte, completion_scope};
    let scope = completion_scope(source, char_to_byte(source, cursor));
    if scope == CompletionScope::Outer
        && !repl.completion_ui.integrated_completion.restricted_abbr_at(
            &completion::integrated::CompletionInput::new(source, cursor),
        )
        && completion::integrated::parameter_word_at_cursor(source, cursor)
            == completion::integrated::ParameterWord::None
    {
        let _ = repl.shell.exec_completion_hooks(source, cursor);
    }

    // Use the new integrated completion engine with current directory context
    let current_dir = repl.terminal_ui.prompt.read().current_path().to_path_buf();

    debug!(
        "Using IntegratedCompletionEngine for input: '{}' at position {}",
        source, cursor
    );

    repl.sync_completion_jobs();

    // Keep the first Tab request alive while cold dynamic data is collected.
    // Editing and cancellation interrupt the wait without entering fallback.
    let CompletionResult {
        disposition,
        candidates: engine_candidates,
        framework: completion_framework,
        replacement_range,
        path_component,
    } = match super::completion_wait::collect(repl, source, cursor, &current_dir).await {
        Ok(result) => result,
        Err(flow) => return Ok(flow),
    };

    if disposition == CompletionDisposition::Suppressed {
        return Ok(ReplControlFlow::Continue);
    }
    let source_range = replacement_range.unwrap_or(lexical_range);
    let Some(start) = source_range.start.checked_sub(prefix_chars) else {
        return Ok(ReplControlFlow::Continue);
    };
    let replacement_range = CompletionReplacementRange {
        start,
        end: source_range.end - prefix_chars,
    };

    debug!(
        "IntegratedCompletionEngine returned {} candidates (framework: {:?})",
        engine_candidates.len(),
        completion_framework
    );

    // Attempt to get completion result
    // First try with integrated engine
    if !engine_candidates.is_empty() {
        let (format_source, offset) = match &scope {
            CompletionScope::Substitution(body) => {
                (&source[body.clone()], source[..body.start].chars().count())
            }
            _ => (source, 0),
        };
        let format_range = CompletionReplacementRange {
            start: source_range.start - offset,
            end: source_range.end - offset,
        };
        let selection_query = path_component.as_ref().map_or_else(
            || {
                completion::shell_path::query_for_range(
                    format_source,
                    format_range.start,
                    (cursor - offset).min(format_range.end),
                )
            },
            |component| component.query(),
        );

        // If integrated engine returned candidates, show them with skim selector
        let completion_candidates: Vec<completion::Candidate> = repl
            .completion_ui
            .integrated_completion
            .to_candidates(engine_candidates);
        let (completion_candidates, component_edits) =
            if let Some(component) = path_component.as_ref() {
                let (candidates, edits) =
                    component.prepare(completion_candidates, format_source, format_range);
                (candidates, Some(edits))
            } else {
                (
                    completion::shell_path::prepare_tab_candidates_for_range(
                        completion_candidates,
                        format_source,
                        format_range,
                    ),
                    None,
                )
            };
        let resolve = move |text: String| match &component_edits {
            Some(edits) => edits.resolve(text, format_range.start, replacement_range),
            None => (replacement_range, text),
        };

        let res = completion::selection::select_word_completion(
            completion_candidates,
            &selection_query,
            &prompt_text,
            input_text,
            completion_framework,
        );

        if let Some(flow) = apply_selection(repl, input_text, expected_cursor, res, resolve) {
            return Ok(flow);
        }
        if path_component.is_some() {
            return Ok(ReplControlFlow::Continue);
        }
    }

    if scope != CompletionScope::Outer {
        return Ok(ReplControlFlow::Continue);
    }

    // If no candidates from integrated engine, fall back to legacy completion system
    debug!("No candidates from IntegratedCompletionEngine, falling back to legacy completion");
    let legacy_query = range_text(
        source,
        CompletionReplacementRange {
            start: source_range.start,
            end: cursor.min(source_range.end),
        },
    );
    let raw_token = range_text(source, source_range);
    let completion_result = completion::input_completion_at(
        source,
        cursor,
        repl,
        Some(&legacy_query),
        Some(&raw_token),
        &prompt_text,
        input_text,
    )
    .await;

    // Process the completion result
    let mut completion_handled = false;
    match completion_result {
        completion::CompletionSelection::Cancelled => {
            repl.completion_ui.start_completion = true;
            return Ok(ReplControlFlow::Continue);
        }
        completion::CompletionSelection::Event(event) => {
            repl.completion_ui.start_completion = true;
            return Ok(ReplControlFlow::ReplayInput(event));
        }
        completion::CompletionSelection::Selected(val) => {
            debug!("Completion selected: '{}'", val);
            crate::repl::state::apply_completion_range(
                &mut repl.input,
                input_text,
                expected_cursor,
                replacement_range.start,
                replacement_range.end,
                &val,
            );
            completion_handled = true;
        }
        completion::CompletionSelection::Interactive(items, query) => {
            let query = query.unwrap_or_default();
            let expected_input = input_text.to_owned();
            return Ok(ReplControlFlow::RunInteractive(Box::new(move || {
                use crate::completion::framework::SkimCompletionFramework;
                let result = SkimCompletionFramework::run_with_skim(items, Some(query));
                Ok(result.map(|text| {
                    completion_action(text, replacement_range, expected_input, expected_cursor)
                }))
            })));
        }
        completion::CompletionSelection::Input(text) => {
            apply_inline_input(&mut repl.input, input_text, expected_cursor, &text);
            completion_handled = true;
        }
        completion::CompletionSelection::None => {
            // No completion found
        }
    }

    if !completion_handled {
        // An unrestricted argument can still use the inline suggestion.
        // Command positions and typed slots use their own selected candidates.
        if repl
            .completion_ui
            .integrated_completion
            .generic_completion_at(source, cursor)
            == completion::integrated::GenericCompletion::Files
            && repl.accept_suggestion(SuggestionAcceptMode::Word)
        {
            debug!("No standard completion, accepted suggestion word fallback");
            completion_handled = true;
        } else {
            debug!("No completion selected and no suggestion to accept");
        }
    }
    if !completion_handled && let Some(receipt) = runtime.take_path_request() {
        repl.completion_ui.path_feedback.request_scan(
            input_text,
            expected_cursor,
            repl.shell
                .environment
                .read()
                .completion_state
                .path_generation,
            receipt,
        );
    }

    // Force a redraw after completion to update the display
    repl.completion_ui.start_completion = true;
    Ok(ReplControlFlow::Continue)
}

fn apply_selection(
    repl: &mut Repl<'_>,
    input_text: &str,
    expected_cursor: usize,
    res: completion::CompletionSelection,
    resolve: impl FnOnce(String) -> (CompletionReplacementRange, String) + Send + 'static,
) -> Option<ReplControlFlow> {
    match res {
        completion::CompletionSelection::Cancelled => {
            repl.completion_ui.start_completion = true;
            Some(ReplControlFlow::Continue)
        }
        completion::CompletionSelection::Event(event) => {
            repl.completion_ui.start_completion = true;
            Some(ReplControlFlow::ReplayInput(event))
        }
        completion::CompletionSelection::Selected(val) => {
            debug!("Completion selected: '{}'", val);
            let (range, val) = resolve(val);
            crate::repl::state::apply_completion_range(
                &mut repl.input,
                input_text,
                expected_cursor,
                range.start,
                range.end,
                &val,
            );
            repl.completion_ui.start_completion = true;
            Some(ReplControlFlow::Continue)
        }
        completion::CompletionSelection::Interactive(items, query) => {
            // Return control flow to run interactive completion (Skim)
            let query = query.unwrap_or_default();
            let candidates = items;
            let expected_input = input_text.to_owned();
            Some(ReplControlFlow::RunInteractive(Box::new(move || {
                use crate::completion::framework::SkimCompletionFramework;
                let result = SkimCompletionFramework::run_with_skim(candidates, Some(query));
                Ok(result.map(|text| {
                    let (range, text) = resolve(text);
                    completion_action(text, range, expected_input, expected_cursor)
                }))
            })))
        }
        completion::CompletionSelection::Input(text) => {
            apply_inline_input(&mut repl.input, input_text, expected_cursor, &text);
            repl.completion_ui.start_completion = true;
            Some(ReplControlFlow::Continue)
        }
        completion::CompletionSelection::None => None,
    }
}

fn apply_inline_input(input: &mut Input, expected_input: &str, expected_cursor: usize, text: &str) {
    if input.as_str() == expected_input && input.cursor() == expected_cursor {
        input.insert_str(text);
    }
}

fn completion_action(
    text: String,
    range: CompletionReplacementRange,
    expected_input: String,
    expected_cursor: usize,
) -> crate::repl::state::InteractiveAction {
    crate::repl::state::InteractiveAction::ReplaceRange {
        expected_input,
        expected_cursor,
        start: range.start,
        end: range.end,
        text,
    }
}

fn range_text(input: &str, range: CompletionReplacementRange) -> String {
    input
        .chars()
        .skip(range.start)
        .take(range.end.saturating_sub(range.start))
        .collect()
}

/// Surface an AI expansion failure to the user.
///
/// These paths used to only write to the trace log, so a request that the
/// safety policy rejected looked exactly like a key that did nothing.
fn notify_ai_failure(repl: &mut Repl<'_>, what: &str, err: &anyhow::Error) {
    let mut renderer = TerminalRenderer::new();
    let line = format!("dsh: {what}: {err}").replace(['\n', '\r'], " ");
    crate::repl::render::print_above_prompt(repl, &mut renderer, &[line]);
    renderer.flush().ok();
}

#[cfg(test)]
mod tests {
    use super::{completion_action, range_text};
    use crate::completion::integrated::CompletionReplacementRange;
    use crate::input::{Input, InputConfig};
    use crate::repl::state::InteractiveAction;

    fn input_state(input: &str) -> Input {
        let mut state = Input::new(InputConfig::default());
        state.reset(input.to_string());
        state
    }

    #[tokio::test]
    async fn tab_preserves_suppressed_regions_and_replaces_middle_legacy_word() {
        use crate::{environment::Environment, repl::Repl, shell::Shell};
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture
            .path()
            .join("界e\u{301}-audit-unique-completion.txt");
        std::fs::write(&path, "fixture").unwrap();
        let prefix = path.to_string_lossy().trim_end_matches(".txt").to_string();
        for before in [
            format!("echo # {prefix}"),
            format!("echo |: select {prefix}"),
            format!("echo |> {prefix}"),
            format!("echo |:\n select {prefix}"),
        ] {
            let env = Environment::new_synthetic();
            env.write().variable_state.paths.clear();
            let mut shell = Shell::new(env);
            let mut repl = Repl::new(&mut shell);
            repl.input.reset(before.clone());
            super::handle_trigger_completion(&mut repl).await.unwrap();
            assert_eq!(repl.input.as_str(), before);
        }
        let env = Environment::new_synthetic();
        env.write().variable_state.paths.clear();
        let mut shell = Shell::new(env);
        let mut repl = Repl::new(&mut shell);
        let before = format!("git switch {prefix}.txt tail");
        repl.input.reset(before.clone());
        repl.input
            .move_to(format!("git switch {prefix}").chars().count());
        super::handle_trigger_completion(&mut repl).await.unwrap();
        assert_eq!(repl.input.as_str(), before);
    }

    #[test]
    fn inline_typing_inserts_source_at_middle_cursor_without_reencoding() {
        for (marked, expected) in [
            (r"echo dir\ with\ space/fo§", r"echo dir\ with\ space/fox"),
            ("probe ol§d tail", "probe olxd tail"),
            ("echo 界e§\u{301} tail", "echo 界ex\u{301} tail"),
            ("echo \"dir with space/fo§", "echo \"dir with space/fox"),
            ("echo 'dir with space/fo§", "echo 'dir with space/fox"),
            ("echo | fo§", "echo | fox"),
            ("echo | §", "echo | x"),
        ] {
            let cursor = marked[..marked.find('§').unwrap()].chars().count();
            let before = &marked.replace('§', "");
            let mut input = input_state(before);
            input.move_to(cursor);
            super::apply_inline_input(&mut input, before, cursor, "x");
            assert_eq!(input.as_str(), expected);
        }
    }

    #[test]
    fn inline_typing_rejects_stale_input_and_cursor() {
        for (new_input, cursor) in [("echo newer", 7), ("echo old", 8)] {
            let mut input = input_state(new_input);
            input.move_to(cursor);
            super::apply_inline_input(&mut input, "echo old", 7, "x");
            assert_eq!(input.as_str(), new_input);
            assert_eq!(input.cursor(), cursor);
        }
    }

    #[test]
    fn delayed_and_inline_completion_only_apply_to_original_editor_snapshot() {
        use crate::completion::{
            display::Candidate, framework::SkimCompletionFramework,
            shell_path::format_candidates_for_token,
        };
        use skim::SkimItem;
        let before = "echo 界 old tail";
        let candidates =
            format_candidates_for_token(vec![Candidate::Basic("hello world".into())], None);
        // Inline uses the displayed candidate's output; Skim's deterministic
        // single-result path shares its production output contract.
        for text in [
            candidates[0].output().to_string(),
            SkimCompletionFramework::run_with_skim(candidates.clone(), None).unwrap(),
        ] {
            let action = completion_action(
                text,
                CompletionReplacementRange { start: 7, end: 10 },
                before.into(),
                8,
            );
            let InteractiveAction::ReplaceRange {
                expected_input,
                expected_cursor,
                start,
                end,
                text,
            } = action
            else {
                panic!("range action required")
            };
            for (new_input, new_cursor, applies) in [
                (before, 8, true),
                (before, 9, false),
                ("echo newer text", 8, false),
            ] {
                let mut input = input_state(new_input);
                input.move_to(new_cursor);
                let applied = crate::repl::state::apply_completion_range(
                    &mut input,
                    &expected_input,
                    expected_cursor,
                    start,
                    end,
                    &text,
                );
                assert_eq!(applied, applies);
                assert_eq!(
                    input.as_str(),
                    if applies {
                        "echo 界 hello\\ world tail"
                    } else {
                        new_input
                    }
                );
                if applies {
                    let completed_cursor = input.cursor();
                    assert!(input.undo());
                    assert_eq!(input.as_str(), before);
                    assert_eq!(input.cursor(), expected_cursor);
                    assert!(input.redo());
                    assert_eq!(input.as_str(), "echo 界 hello\\ world tail");
                    assert_eq!(input.cursor(), completed_cursor);
                }
            }
        }
    }

    #[test]
    fn integrated_replacement_range_creates_replace_range_action() {
        let action = completion_action(
            "dev-cluster".to_string(),
            CompletionReplacementRange { start: 18, end: 20 },
            "original".to_string(),
            12,
        );

        assert!(matches!(
            action,
            InteractiveAction::ReplaceRange {
                start: 18,
                end: 20,
                text, ..
            } if text == "dev-cluster"
        ));
    }

    #[test]
    fn range_text_uses_replacement_range() {
        assert_eq!(
            range_text(
                "kubectl --context=de",
                CompletionReplacementRange { start: 18, end: 20 }
            ),
            "de"
        );
        assert_eq!(
            range_text(
                "kubectl --context=",
                CompletionReplacementRange { start: 18, end: 18 }
            ),
            ""
        );
        assert_eq!(
            range_text(
                r#"cat "dir with space/foo"#,
                CompletionReplacementRange { start: 4, end: 23 }
            ),
            r#""dir with space/foo"#
        );
    }
}

#[cfg(test)]
mod cursor_context_tests {
    #[tokio::test]
    async fn actual_tab_uses_files_for_redirect_targets_at_middle_cursor() {
        use crate::{environment::Environment, repl::Repl, shell::Shell};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("界é audit.txt");
        std::fs::write(&path, "fixture").unwrap();
        let prefix = path
            .to_string_lossy()
            .trim_end_matches("it.txt")
            .to_string();
        for (left, suffix) in [
            ("bg > ", " tail"),
            ("bg >", " tail"),
            ("bg >>", " tail"),
            ("echo ok && bg > ", " tail"),
            ("| bg > ", " tail"),
            ("bg -- > ", " tail"),
            ("echo 日本語 > ", " |? summarize errors (if any) |& notes"),
            ("bg > ", " |! explain |? literally"),
            ("bg > ", "; next |& broken"),
        ] {
            let environment = Environment::new_synthetic();
            environment.write().variable_state.paths.clear();
            let mut shell = Shell::new(environment);
            let mut repl = Repl::new(&mut shell);
            let before = format!("{left}\"{prefix}wrong\"{suffix}");
            repl.input.reset(before);
            repl.input
                .move_to(format!("{left}\"{prefix}").chars().count());
            super::handle_trigger_completion(&mut repl).await.unwrap();
            assert_eq!(
                repl.input.as_str(),
                format!("{left}\"{}\"{suffix}", path.display())
            );
        }
    }
}

#[cfg(test)]
mod descriptor_tab_tests {
    #[tokio::test]
    async fn tab_preserves_descriptor_targets_and_operator_interiors() {
        use crate::{environment::Environment, repl::Repl, shell::Shell};
        for marked in [
            "bg 2>&12345§",
            "bg 2>&§1",
            "unknown 2<&0§",
            "echo 日 && bg 2>§&1",
            "bg >§>out",
        ] {
            let cursor = marked[..marked.find('§').unwrap()].chars().count();
            let before = marked.replace('§', "");
            let env = Environment::new_synthetic();
            env.write().variable_state.paths.clear();
            let mut shell = Shell::new(env);
            let mut repl = Repl::new(&mut shell);
            repl.input.reset(before.clone());
            repl.input.move_to(cursor);
            super::handle_trigger_completion(&mut repl).await.unwrap();
            assert_eq!(repl.input.as_str(), before, "{marked}");
            assert_eq!(repl.input.cursor(), cursor, "{marked}");
        }
    }
}
