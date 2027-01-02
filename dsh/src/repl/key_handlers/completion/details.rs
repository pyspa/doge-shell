//! Inspect the same cached suggestion that Right would accept.
use crate::repl::Repl;
use crate::suggestion::SuggestionSource;
use crate::terminal::renderer::TerminalRenderer;

fn details(repl: &Repl<'_>) -> Option<Vec<String>> {
    let input = repl.state.logical_input(repl.input.as_str());
    let mut sources = Vec::new();
    let suffix = if repl.input.is_empty()
        && let Some(fix) = repl
            .ai_ui
            .auto_fix_suggestion
            .as_ref()
            .filter(|f| f.has_fix())
    {
        sources.push("Quick fix");
        fix.replacement.as_str()
    } else {
        let suffix = repl.acceptable_suffix()?;
        if repl.completion_suffix().is_some() {
            sources.push(if repl.completion_ui.history_prediction {
                "History"
            } else {
                "Completion"
            });
        }
        let manager = &repl.ai_ui.suggestion_manager;
        let prefix = if repl.has_forced_inline_suggestion() {
            repl.input.as_str()
        } else {
            &input
        };
        for candidate in manager.active.iter().chain(&manager.candidates) {
            if candidate.full.strip_prefix(prefix) == Some(suffix) {
                let label = match candidate.source {
                    SuggestionSource::Ai => "AI",
                    SuggestionSource::History => "History",
                    SuggestionSource::Completion => "Completion",
                };
                if !sources.contains(&label) {
                    sources.push(label);
                }
            }
        }
        suffix
    };
    let start = input.chars().count();
    let end = start + suffix.chars().count();
    // Leave shell quoting and backslashes intact while neutralizing controls.
    let mut preview = String::new();
    for c in input.chars().chain(suffix.chars()) {
        if matches!(c, '\'' | '"' | '\\') {
            preview.push(c);
        } else {
            preview.extend(c.escape_debug());
        }
    }
    Some(vec![
        format!(
            "Source: {}   Insert at {start}   Result range [{start}, {end})",
            sources.join(" + ")
        ),
        format!("After Right: {preview}"),
    ])
}

pub(crate) fn inspect_suggestion(repl: &mut Repl<'_>) {
    let lines = details(repl).unwrap_or_else(|| vec!["No inline suggestion".into()]);
    let mut renderer = TerminalRenderer::new();
    crate::repl::render::print_above_prompt(repl, &mut renderer, &lines);
    renderer.flush().ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{environment::Environment, shell::Shell, suggestion::SuggestionState};

    #[tokio::test]
    async fn preview_groups_only_matching_sources_and_matches_acceptance() {
        let mut shell = Shell::new(Environment::new_synthetic());
        let mut repl = Repl::new(&mut shell);
        repl.input.reset("echo 界".into());
        let full = "echo 界面";
        let state = |source| SuggestionState {
            full: full.into(),
            source,
        };
        repl.ai_ui.suggestion_manager.update_candidates(vec![
            state(SuggestionSource::History),
            state(SuggestionSource::Ai),
            SuggestionState {
                full: "echo 界other".into(),
                source: SuggestionSource::Completion,
            },
        ]);
        let lines = details(&repl).unwrap();
        assert!(lines[0].contains("History + AI ") && lines[0].contains("[6, 7)"));
        assert_eq!(repl.input.as_str(), "echo 界");
        assert!(repl.accept_active_suggestion());
        assert_eq!(lines[1], format!("After Right: {}", repl.input.as_str()));
        assert!(details(&repl).is_none());
        repl.input.completion = Some(format!(r"{full} 'file name' a\ b"));
        assert_eq!(
            details(&repl).unwrap()[1],
            r"After Right: echo 界面 'file name' a\ b"
        );
        repl.input.completion = Some(format!("{full} \x1b[H"));
        assert!(!details(&repl).unwrap()[1].contains('\x1b'));
        repl.input.move_to(1);
        assert!(details(&repl).is_none());
    }
}
