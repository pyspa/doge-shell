use super::display::{Candidate, CompletionConfig, CompletionDisplay};
use super::ui::{CompletionInteraction, CompletionOutcome, TerminalEventSource};
use crossterm::{cursor, execute};
use skim::prelude::*;
use skim::{Skim, SkimItemReceiver, SkimItemSender};
use std::io::stdout;
use std::sync::Arc;
use tracing::{debug, warn};

/// Common parameters required to render completion candidates.
#[derive(Debug)]
pub struct CompletionRequest<'a> {
    pub items: Vec<Candidate>,
    pub query: Option<&'a str>,
    pub prompt_text: &'a str,
    pub input_text: &'a str,
    pub config: CompletionConfig,
}

impl<'a> CompletionRequest<'a> {
    pub fn new(
        items: Vec<Candidate>,
        query: Option<&'a str>,
        prompt_text: &'a str,
        input_text: &'a str,
        config: CompletionConfig,
    ) -> Self {
        Self {
            items,
            query,
            prompt_text,
            input_text,
            config,
        }
    }
}

/// Rendering backends available for completion selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionFrameworkKind {
    Inline,
    Skim,
}

/// Trait implemented by completion presentation backends.
/// Result of a completion selection attempt.
#[derive(Debug, PartialEq)]
pub enum CompletionSelection {
    Selected(String),
    /// Printable source typed while the Inline chooser is open. This is an
    /// editor insertion at the current cursor, never a candidate replacement.
    Input(String),
    /// Resume the normal editor with the original key/paste/resize event.
    Event(crossterm::event::Event),
    Cancelled,
    None,
    Interactive(Vec<Candidate>, Option<String>),
}

/// Trait implemented by completion presentation backends.
pub trait CompletionFramework {
    fn select(&self, request: CompletionRequest<'_>) -> CompletionSelection;
}

/// Terminal-native grid renderer backed by [`CompletionDisplay`].
#[derive(Debug, Default)]
pub struct InlineCompletionFramework;

impl CompletionFramework for InlineCompletionFramework {
    fn select(&self, request: CompletionRequest<'_>) -> CompletionSelection {
        let CompletionRequest {
            items,
            prompt_text,
            input_text,
            config,
            ..
        } = request;

        let mut display =
            CompletionDisplay::new_with_config(items, prompt_text, input_text, config);
        let mut controller = CompletionInteraction::new(TerminalEventSource);

        match controller.run(&mut display) {
            Ok(outcome) => inline_selection(outcome),
            Err(error) => {
                warn!("Completion interaction failed: {}", error);
                let _ = display.clear_display();
                let _ = execute!(stdout(), cursor::Show);
                CompletionSelection::None
            }
        }
    }
}

pub(crate) fn inline_selection(outcome: CompletionOutcome) -> CompletionSelection {
    match outcome {
        CompletionOutcome::Submitted(value) => CompletionSelection::Selected(value),
        CompletionOutcome::Input(value) => CompletionSelection::Input(value),
        CompletionOutcome::Event(event) => CompletionSelection::Event(event),
        CompletionOutcome::Cancelled | CompletionOutcome::NoSelection => {
            CompletionSelection::Cancelled
        }
    }
}

pub(super) fn matches_word_prefix(item: &Candidate, query: &str) -> bool {
    let name = item.get_display_name();
    name.starts_with(query)
        || query
            .strip_prefix("./")
            .is_some_and(|q| name.starts_with(q))
}

/// Fuzzy finder UI powered by the `skim` crate.
#[derive(Debug, Default)]
pub struct SkimCompletionFramework;

impl SkimCompletionFramework {
    pub fn run_with_skim(items: Vec<Candidate>, query: Option<String>) -> Option<String> {
        let auto_select = query
            .as_deref()
            .is_none_or(|q| items.iter().all(|item| matches_word_prefix(item, q)));
        if items.len() == 1 {
            if auto_select {
                return Some(items[0].output().to_string());
            }
            // The candidate has already been matched by the provider. Do not
            // reinterpret the token as a skim pattern or select it on startup.
            return Self::pick_with_skim(items, None, false);
        }

        Self::pick_with_skim(items, query, auto_select)
    }

    pub(crate) fn pick_with_skim(
        items: Vec<Candidate>,
        query: Option<String>,
        select_1: bool,
    ) -> Option<String> {
        // Spawn a separate thread to run Skim, isolating it from the tokio runtime
        // This prevents "Cannot start a runtime from within a runtime" panics
        std::thread::spawn(move || {
            let shell_path = std::env::var_os("PATH");
            let options = match skim_options(query, select_1, shell_path.as_deref()).build() {
                Ok(options) => options,
                Err(err) => {
                    warn!("Failed to build skim options: {}", err);
                    return None;
                }
            };

            let (tx_item, rx_item): (SkimItemSender, SkimItemReceiver) = unbounded();
            for item in items {
                let _ = tx_item.send(vec![Arc::new(item)]);
            }
            drop(tx_item);

            let selected = Skim::run_with(options, Some(rx_item))
                .ok()
                .map(|out| {
                    if out.is_abort {
                        Vec::new()
                    } else {
                        out.selected_items
                    }
                })
                .unwrap_or_default();

            selected
                .first()
                .map(|candidate| candidate.output().to_string())
        })
        .join()
        .unwrap_or_else(|e| {
            warn!("Skim thread panicked: {:?}", e);
            None
        })
    }
}

fn skim_options(
    query: Option<String>,
    select_1: bool,
    shell_path: Option<&std::ffi::OsStr>,
) -> SkimOptionsBuilder {
    let mut builder = SkimOptionsBuilder::default();
    builder.select_1(select_1);
    builder.bind(vec![
        "Enter:accept".to_string(),
        "ctrl-o:toggle-preview".to_string(),
    ]);
    // Skim launches preview commands through `Command::new("sh")`, using
    // the process PATH. Its spawn-error path calls blocking_send from inside
    // its async runtime. Omit the preview pane when that shell is unavailable.
    if shell_path.is_none_or(|path| {
        std::env::split_paths(path)
            .any(|dir| crate::environment::is_executable_file(&dir.join("sh")))
    }) {
        builder.preview(String::new());
        builder.preview_window("right:50%:wrap");
    }
    if let Some(query) = query {
        builder.query(query);
    }
    builder
}

impl CompletionFramework for SkimCompletionFramework {
    fn select(&self, request: CompletionRequest<'_>) -> CompletionSelection {
        debug!(
            "SkimCompletionFramework selecting from {} candidates (query={:?})",
            request.items.len(),
            request.query
        );
        CompletionSelection::Interactive(request.items, request.query.map(|s| s.to_string()))
    }
}

/// Runs the inline grid purely as a chooser and returns the picked candidate.
///
/// This is not word completion: callers insert the result wholesale, so a
/// printable keystroke dismisses the list instead of being folded back into the
/// token under the cursor the way [`InlineCompletionFramework::select`] does.
pub fn pick_candidate(
    items: Vec<Candidate>,
    prompt_text: &str,
    input_text: &str,
) -> Option<String> {
    if items.is_empty() {
        return None;
    }

    let mut display = CompletionDisplay::new_with_config(
        items,
        prompt_text,
        input_text,
        CompletionConfig::default(),
    );
    let mut controller = CompletionInteraction::new(TerminalEventSource);

    match controller.run(&mut display) {
        Ok(CompletionOutcome::Submitted(value)) => Some(value),
        Ok(_) => None,
        Err(error) => {
            warn!("Candidate picker failed: {}", error);
            let _ = display.clear_display();
            let _ = execute!(stdout(), cursor::Show);
            None
        }
    }
}

pub fn select_with_framework_kind(
    kind: CompletionFrameworkKind,
    request: CompletionRequest<'_>,
) -> CompletionSelection {
    match kind {
        CompletionFrameworkKind::Inline => InlineCompletionFramework.select(request),
        CompletionFrameworkKind::Skim => SkimCompletionFramework.select(request),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skim_omits_command_preview_without_a_shell_on_process_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shell_path = Some(dir.path().as_os_str());
        assert!(
            skim_options(None, false, shell_path)
                .build()
                .unwrap()
                .preview
                .is_none()
        );
        let sh = dir.path().join("sh");
        std::fs::write(&sh, "").unwrap();
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            skim_options(None, false, shell_path)
                .build()
                .unwrap()
                .preview
                .is_some()
        );
    }
}
