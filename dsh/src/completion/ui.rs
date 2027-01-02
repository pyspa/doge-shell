//! Inline completion interaction and terminal event interpretation.
//! Candidate navigation stays in the chooser; editor events retain their
//! modifiers and paste payload when returned to the normal REPL dispatcher.
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use tracing::debug;

/// Abstraction over the display implementation so it can be tested
pub trait CompletionUi {
    fn show(&mut self) -> Result<()>;
    fn refresh_selection(&mut self) -> Result<()>;
    fn clear(&mut self) -> Result<()>;
    fn move_up(&mut self);
    fn move_down(&mut self);
    fn move_left(&mut self);
    fn move_right(&mut self);
    fn move_page_up(&mut self) {}
    fn move_page_down(&mut self) {}
    fn move_home(&mut self) {}
    fn move_end(&mut self) {}
    fn selected_output(&self) -> Option<String>;
}

/// Source of input events (terminal during runtime, stub during tests)
pub trait CompletionEventSource {
    fn next_event(&mut self) -> Result<Event>;
}

/// Default terminal-backed event source
#[derive(Default)]
pub struct TerminalEventSource;

impl CompletionEventSource for TerminalEventSource {
    fn next_event(&mut self) -> Result<Event> {
        Ok(event::read()?)
    }
}

/// Result of the completion interaction loop
#[derive(Debug, PartialEq, Eq)]
pub enum CompletionOutcome {
    Submitted(String),
    Input(String),
    Event(Event),
    Cancelled,
    NoSelection,
}

/// Controller that drives the completion UI using an event source
pub struct CompletionInteraction<E> {
    event_source: E,
}

impl<E> CompletionInteraction<E> {
    pub fn new(event_source: E) -> Self {
        Self { event_source }
    }
}

impl<E> CompletionInteraction<E>
where
    E: CompletionEventSource,
{
    pub fn run<U>(&mut self, ui: &mut U) -> Result<CompletionOutcome>
    where
        U: CompletionUi,
    {
        ui.show()?;

        loop {
            let event = self.event_source.next_event()?;
            let command = interpret_event(&event);
            match command {
                InteractionCommand::MoveUp => {
                    ui.move_up();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MoveDown => {
                    ui.move_down();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MoveLeft => {
                    ui.move_left();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MoveRight => {
                    ui.move_right();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MovePageUp => {
                    ui.move_page_up();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MovePageDown => {
                    ui.move_page_down();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MoveHome => {
                    ui.move_home();
                    ui.refresh_selection()?;
                }
                InteractionCommand::MoveEnd => {
                    ui.move_end();
                    ui.refresh_selection()?;
                }
                InteractionCommand::Submit => {
                    let selection = ui.selected_output();
                    ui.clear()?;
                    if let Some(value) = selection {
                        debug!("Completion submitted: {}", value);
                        return Ok(CompletionOutcome::Submitted(value));
                    }
                    debug!("Completion confirmed without selection");
                    return Ok(CompletionOutcome::NoSelection);
                }
                InteractionCommand::Input(ch) => {
                    ui.clear()?;
                    debug!("Completion cancelled by input");
                    return Ok(CompletionOutcome::Input(ch.to_string()));
                }
                InteractionCommand::Cancel => {
                    ui.clear()?;
                    debug!("Completion cancelled by user");
                    return Ok(CompletionOutcome::Cancelled);
                }
                InteractionCommand::Replay => {
                    ui.clear()?;
                    return Ok(CompletionOutcome::Event(event));
                }
                InteractionCommand::Noop => {}
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum InteractionCommand {
    MoveUp,
    MoveDown,
    MoveLeft,
    MoveRight,
    MovePageUp,
    MovePageDown,
    MoveHome,
    MoveEnd,
    Submit,
    Input(char),
    Cancel,
    Replay,
    Noop,
}

fn interpret_event(event: &Event) -> InteractionCommand {
    match event {
        Event::Key(key) => {
            if key.kind == event::KeyEventKind::Release {
                return InteractionCommand::Noop;
            }

            match (key.code, key.modifiers) {
                (KeyCode::Up, KeyModifiers::NONE) => InteractionCommand::MoveUp,
                (KeyCode::Down, KeyModifiers::NONE) => InteractionCommand::MoveDown,
                (KeyCode::Left, KeyModifiers::NONE) | (KeyCode::BackTab, _) => {
                    InteractionCommand::MoveLeft
                }
                (KeyCode::Right, KeyModifiers::NONE) | (KeyCode::Tab, KeyModifiers::NONE) => {
                    InteractionCommand::MoveRight
                }
                (KeyCode::PageUp, KeyModifiers::NONE) => InteractionCommand::MovePageUp,
                (KeyCode::PageDown, KeyModifiers::NONE) => InteractionCommand::MovePageDown,
                (KeyCode::Home, KeyModifiers::NONE) => InteractionCommand::MoveHome,
                (KeyCode::End, KeyModifiers::NONE) => InteractionCommand::MoveEnd,
                (KeyCode::Enter, KeyModifiers::NONE) => InteractionCommand::Submit,
                (KeyCode::Esc, _)
                | (KeyCode::Char('c'), KeyModifiers::CONTROL)
                | (KeyCode::Char('g'), KeyModifiers::CONTROL) => InteractionCommand::Cancel,
                (KeyCode::Char(ch), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                    InteractionCommand::Input(ch)
                }
                _ => InteractionCommand::Replay,
            }
        }
        Event::Paste(_) | Event::Resize(..) => InteractionCommand::Replay,
        _ => InteractionCommand::Noop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;
    use crossterm::event::KeyEvent;

    struct TestEventSource {
        events: Vec<Event>,
        index: usize,
    }

    impl TestEventSource {
        fn new(events: Vec<Event>) -> Self {
            Self { events, index: 0 }
        }
    }

    impl CompletionEventSource for TestEventSource {
        fn next_event(&mut self) -> Result<Event> {
            if let Some(event) = self.events.get(self.index) {
                self.index += 1;
                Ok(event.clone())
            } else {
                Err(anyhow!("no more events"))
            }
        }
    }

    #[derive(Default)]
    struct MockUi {
        show_calls: usize,
        refresh_calls: usize,
        clear_calls: usize,
        move_up_calls: usize,
        move_down_calls: usize,
        move_left_calls: usize,
        move_right_calls: usize,
        move_page_up_calls: usize,
        move_page_down_calls: usize,
        move_home_calls: usize,
        move_end_calls: usize,
        selected: Option<String>,
    }

    impl CompletionUi for MockUi {
        fn show(&mut self) -> Result<()> {
            self.show_calls += 1;
            Ok(())
        }

        fn refresh_selection(&mut self) -> Result<()> {
            self.refresh_calls += 1;
            Ok(())
        }

        fn clear(&mut self) -> Result<()> {
            self.clear_calls += 1;
            Ok(())
        }

        fn move_up(&mut self) {
            self.move_up_calls += 1;
        }

        fn move_down(&mut self) {
            self.move_down_calls += 1;
        }

        fn move_left(&mut self) {
            self.move_left_calls += 1;
        }

        fn move_right(&mut self) {
            self.move_right_calls += 1;
        }

        fn move_page_up(&mut self) {
            self.move_page_up_calls += 1;
        }

        fn move_page_down(&mut self) {
            self.move_page_down_calls += 1;
        }

        fn move_home(&mut self) {
            self.move_home_calls += 1;
        }

        fn move_end(&mut self) {
            self.move_end_calls += 1;
        }

        fn selected_output(&self) -> Option<String> {
            self.selected.clone()
        }
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn ctrl(code: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(code), KeyModifiers::CONTROL))
    }

    #[test]
    fn inline_printable_event_remains_an_editor_insertion() {
        let mut ui = MockUi {
            selected: Some("candidate value".into()),
            ..MockUi::default()
        };
        let mut controller =
            CompletionInteraction::new(TestEventSource::new(vec![key(KeyCode::Char('界'))]));
        let outcome = controller.run(&mut ui).unwrap();
        assert_eq!(
            crate::completion::framework::inline_selection(outcome),
            crate::completion::framework::CompletionSelection::Input("界".into())
        );
        assert_eq!(ui.clear_calls, 1);
    }

    #[test]
    fn submits_selection_and_clears_ui() {
        let mut ui = MockUi {
            selected: Some("ls".to_string()),
            ..MockUi::default()
        };
        let events = vec![key(KeyCode::Enter)];
        let mut controller = CompletionInteraction::new(TestEventSource::new(events));

        let outcome = controller.run(&mut ui).expect("controller run succeeds");

        assert_eq!(outcome, CompletionOutcome::Submitted("ls".to_string()));
        assert_eq!(ui.clear_calls, 1);
        assert_eq!(ui.show_calls, 1);
    }

    #[test]
    fn cancels_on_ctrl_c_or_escape() {
        for event in [ctrl('c'), key(KeyCode::Esc)] {
            let mut ui = MockUi::default();
            let events = vec![event];
            let mut controller = CompletionInteraction::new(TestEventSource::new(events));

            let outcome = controller.run(&mut ui).expect("controller run succeeds");

            assert_eq!(outcome, CompletionOutcome::Cancelled);
            assert_eq!(ui.clear_calls, 1);
            assert_eq!(ui.refresh_calls, 0);
        }
    }

    #[test]
    fn paste_and_modified_edit_keys_are_not_dropped_or_inserted_as_text() {
        for event in [
            Event::Paste("pine".into()),
            ctrl('a'),
            key(KeyCode::Backspace),
            Event::Resize(80, 24),
        ] {
            let mut ui = MockUi::default();
            let mut controller =
                CompletionInteraction::new(TestEventSource::new(vec![event.clone()]));
            let outcome = controller.run(&mut ui).unwrap();
            assert_eq!(outcome, CompletionOutcome::Event(event.clone()));
            assert_eq!(
                crate::completion::framework::inline_selection(outcome),
                crate::completion::framework::CompletionSelection::Event(event)
            );
        }
    }

    #[test]
    fn cancellation_remains_distinct_from_no_candidates() {
        assert_ne!(
            crate::completion::framework::inline_selection(CompletionOutcome::Cancelled),
            crate::completion::framework::CompletionSelection::None,
        );
    }

    #[test]
    fn moves_and_refreshes_selection() {
        let mut ui = MockUi::default();
        let events = vec![key(KeyCode::Down), key(KeyCode::Right), key(KeyCode::Enter)];
        let mut controller = CompletionInteraction::new(TestEventSource::new(events));

        ui.selected = Some("grep".to_string());
        let outcome = controller.run(&mut ui).expect("controller run succeeds");

        assert_eq!(outcome, CompletionOutcome::Submitted("grep".to_string()));
        assert_eq!(ui.move_down_calls, 1);
        assert_eq!(ui.move_right_calls, 1);
        assert_eq!(ui.refresh_calls, 2);
    }

    #[test]
    fn handles_paging_and_jump_keys() {
        let mut ui = MockUi {
            selected: Some("grep".to_string()),
            ..MockUi::default()
        };
        let events = vec![
            key(KeyCode::PageDown),
            key(KeyCode::PageUp),
            key(KeyCode::Home),
            key(KeyCode::End),
            key(KeyCode::Enter),
        ];
        let mut controller = CompletionInteraction::new(TestEventSource::new(events));

        let outcome = controller.run(&mut ui).expect("controller run succeeds");

        assert_eq!(outcome, CompletionOutcome::Submitted("grep".to_string()));
        assert_eq!(ui.move_page_down_calls, 1);
        assert_eq!(ui.move_page_up_calls, 1);
        assert_eq!(ui.move_home_calls, 1);
        assert_eq!(ui.move_end_calls, 1);
        assert_eq!(ui.refresh_calls, 4);
    }
}
