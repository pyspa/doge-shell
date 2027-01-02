use super::*;

const NOW: i64 = 1_700_000_000;

fn entry(command: &str, exit_code: Option<i32>, duration_ms: Option<u64>) -> Entry {
    Entry {
        entry: command.to_string(),
        when: NOW - 120,
        count: 1,
        context: Some("/repo".to_string()),
        exit_code,
        duration_ms,
        cwd: Some("/repo/src".to_string()),
        session_id: Some("session-a".to_string()),
        hostname: Some("host".to_string()),
    }
}

fn picker(entries: Vec<Entry>) -> HistoryPicker {
    let base = HistoryQuery {
        current_cwd: Some("/repo/src".to_string()),
        current_project: Some("/repo".to_string()),
        current_session_id: Some("session-a".to_string()),
        ..Default::default()
    };
    HistoryPicker::new(entries, base, String::new(), NOW)
}

fn sample() -> HistoryPicker {
    picker(vec![
        entry("cargo build", Some(0), Some(4200)),
        entry("cargo test", Some(1), Some(200)),
        entry("git status", Some(0), Some(30)),
    ])
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn commands(picker: &HistoryPicker) -> Vec<String> {
    picker.rows().into_iter().map(|row| row.command).collect()
}

#[test]
fn typing_narrows_results() {
    let mut p = sample();
    assert_eq!(p.matched(), 3);

    assert_eq!(p.on_key(key(KeyCode::Char('g'))), PickerAction::Redraw);
    assert_eq!(p.on_key(key(KeyCode::Char('i'))), PickerAction::Redraw);
    assert_eq!(commands(&p), vec!["git status"]);
}

#[test]
fn matching_is_case_insensitive() {
    let mut p = sample();
    for ch in "CARGO".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.matched(), 2);
}

#[test]
fn backspace_widens_results() {
    let mut p = sample();
    for ch in "git".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.matched(), 1);

    // One backspace leaves "gi", which still only matches git status.
    p.on_key(key(KeyCode::Backspace));
    assert_eq!(p.matched(), 1);

    p.on_key(key(KeyCode::Backspace));
    p.on_key(key(KeyCode::Backspace));
    assert_eq!(p.query(), "");
    assert_eq!(p.matched(), 3);
}

#[test]
fn backspace_on_empty_query_is_a_noop() {
    let mut p = sample();
    assert_eq!(p.on_key(key(KeyCode::Backspace)), PickerAction::Noop);
}

#[test]
fn ctrl_u_clears_the_query() {
    let mut p = sample();
    for ch in "git".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.on_key(ctrl('u')), PickerAction::Redraw);
    assert_eq!(p.query(), "");
    assert_eq!(p.matched(), 3);
}

#[test]
fn ctrl_r_cycles_scope_through_all_four() {
    let mut p = sample();
    assert!(p.header().contains("scope:global"));
    p.on_key(ctrl('r'));
    assert!(p.header().contains("scope:session"));
    p.on_key(ctrl('r'));
    assert!(p.header().contains("scope:cwd"));
    p.on_key(ctrl('r'));
    assert!(p.header().contains("scope:project"));
    p.on_key(ctrl('r'));
    assert!(p.header().contains("scope:global"));
}

#[test]
fn scope_cwd_excludes_entries_from_other_directories() {
    let mut elsewhere = entry("cargo bench", Some(0), Some(10));
    elsewhere.cwd = Some("/other".to_string());
    let mut p = picker(vec![entry("cargo build", Some(0), Some(10)), elsewhere]);
    assert_eq!(p.matched(), 2);

    p.on_key(ctrl('r')); // session
    p.on_key(ctrl('r')); // cwd
    assert_eq!(commands(&p), vec!["cargo build"]);
}

#[test]
fn ctrl_s_cycles_status_any_failure_success() {
    let mut p = sample();
    assert!(p.header().contains("status:any"));

    p.on_key(ctrl('s'));
    assert!(p.header().contains("status:failure"));
    assert_eq!(commands(&p), vec!["cargo test"]);

    p.on_key(ctrl('s'));
    assert!(p.header().contains("status:success"));
    assert_eq!(commands(&p), vec!["cargo build", "git status"]);

    p.on_key(ctrl('s'));
    assert!(p.header().contains("status:any"));
    assert_eq!(p.matched(), 3);
}

#[test]
fn ctrl_t_toggles_slow_filter() {
    let mut p = sample();
    assert!(p.header().contains("slow:off"));

    p.on_key(ctrl('t'));
    assert!(p.header().contains("slow:on"));
    // Only the 4.2s build clears the 1s threshold.
    assert_eq!(commands(&p), vec!["cargo build"]);

    p.on_key(ctrl('t'));
    assert_eq!(p.matched(), 3);
}

#[test]
fn selection_clamps_when_filter_shrinks_results() {
    let mut p = sample();
    p.on_key(key(KeyCode::End));
    assert_eq!(p.selected(), 2);

    // Narrow to a single match; the old index is out of range.
    for ch in "git".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.matched(), 1);
    assert_eq!(p.selected(), 0);
    assert_eq!(p.selected_entry().unwrap().entry, "git status");
}

#[test]
fn viewport_formats_only_visible_matches_and_rebases_selection() {
    let mut p = picker(
        (0..5000)
            .map(|i| entry(&format!("item {i}"), None, None))
            .collect(),
    );
    assert_eq!(p.visible_rows(0), (vec![], None));
    let (rows, selected) = p.visible_rows(26);
    assert_eq!(rows.len(), 26);
    assert_eq!(selected, Some(0));
    assert_eq!(rows[25].command, "item 25");

    p.on_key(key(KeyCode::End));
    let (rows, selected) = p.visible_rows(26);
    assert_eq!(rows.len(), 26);
    assert_eq!(selected, Some(25));
    assert_eq!(rows[0].command, "item 4974");
    assert_eq!(rows[25].command, "item 4999");
    assert_eq!(p.selected(), 4999);
    assert_eq!(p.visible_rows(1).0[0].command, "item 4999");
    assert_eq!(p.visible_rows(0), (vec![], None));

    for ch in "item 499".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.visible_rows(26), (p.rows(), Some(p.selected())));
    p.on_key(key(KeyCode::Char('x')));
    assert_eq!(p.visible_rows(26), (vec![], None));
}

#[test]
fn paging_follows_visible_rows_across_resizes_and_clamps_at_the_ends() {
    use ratatui::{Terminal, backend::TestBackend};
    let mut p = picker(
        (0..40)
            .map(|i| entry(&format!("item {i}"), None, None))
            .collect(),
    );
    let render = |p: &mut HistoryPicker, height| {
        let mut terminal = Terminal::new(TestBackend::new(100, height)).unwrap();
        terminal.draw(|frame| draw(frame, p)).unwrap();
    };
    render(&mut p, 30);
    p.on_key(key(KeyCode::PageDown));
    assert_eq!(p.selected(), 26);
    render(&mut p, 12);
    p.on_key(key(KeyCode::PageUp));
    assert_eq!(p.selected(), 18);
    p.on_key(key(KeyCode::PageDown));
    assert_eq!(p.selected(), 26);
    render(&mut p, 30);
    p.on_key(key(KeyCode::PageDown));
    assert_eq!(p.selected(), 39);
    p.on_key(key(KeyCode::PageUp));
    p.on_key(key(KeyCode::PageUp));
    assert_eq!(p.selected(), 0);
    render(&mut p, 5);
    p.on_key(key(KeyCode::PageDown));
    assert_eq!(p.selected(), 1);
}

#[test]
fn selection_moves_and_stops_at_the_ends() {
    let mut p = sample();
    assert_eq!(p.selected(), 0);
    assert_eq!(p.on_key(key(KeyCode::Up)), PickerAction::Noop);

    assert_eq!(p.on_key(key(KeyCode::Down)), PickerAction::Redraw);
    assert_eq!(p.selected(), 1);
    p.on_key(key(KeyCode::Down));
    assert_eq!(p.selected(), 2);
    assert_eq!(p.on_key(key(KeyCode::Down)), PickerAction::Noop);
}

#[test]
fn ctrl_p_and_ctrl_n_move_the_selection() {
    let mut p = sample();
    p.on_key(ctrl('n'));
    assert_eq!(p.selected(), 1);
    p.on_key(ctrl('p'));
    assert_eq!(p.selected(), 0);
}

#[test]
fn enter_returns_the_raw_multiline_command() {
    let mut p = picker(vec![entry("echo a\necho b", Some(0), None)]);
    // Rendered flat so the row layout survives...
    assert_eq!(commands(&p), vec!["echo a⏎echo b"]);
    // ...but the buffer gets the real command back.
    assert_eq!(
        p.on_key(key(KeyCode::Enter)),
        PickerAction::Accept("echo a\necho b".to_string())
    );
}

#[test]
fn enter_with_no_matches_does_not_accept() {
    let mut p = sample();
    for ch in "zzzz".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(p.matched(), 0);
    // Accepting here would wipe whatever the user had typed.
    assert_eq!(p.on_key(key(KeyCode::Enter)), PickerAction::Noop);
}

#[test]
fn esc_and_ctrl_c_and_ctrl_g_cancel() {
    let mut p = sample();
    assert_eq!(p.on_key(key(KeyCode::Esc)), PickerAction::Cancel);
    assert_eq!(p.on_key(ctrl('c')), PickerAction::Cancel);
    assert_eq!(p.on_key(ctrl('g')), PickerAction::Cancel);
}

#[test]
fn header_reports_filtered_and_total_counts() {
    let mut p = sample();
    assert!(p.header().contains("(3/3"));
    for ch in "git".chars() {
        p.on_key(key(KeyCode::Char(ch)));
    }
    assert!(p.header().contains("(1/3"));
}

#[test]
fn header_flags_that_metadata_is_last_run_only() {
    // The UNIQUE index on the command text means a scope filter matches the
    // last run, not every run; the UI must not imply otherwise.
    assert!(sample().header().contains("last run"));
}

#[test]
fn an_initial_query_is_applied_immediately() {
    let base = HistoryQuery::default();
    let p = HistoryPicker::new(
        vec![
            entry("cargo build", Some(0), None),
            entry("git status", Some(0), None),
        ],
        base,
        "git".to_string(),
        NOW,
    );
    assert_eq!(p.matched(), 1);
}

// === formatting helpers ===

#[test]
fn format_status_distinguishes_success_failure_and_unknown() {
    assert_eq!(format_status(Some(0)), "✔");
    assert_eq!(format_status(Some(2)), "✘2");
    assert_eq!(format_status(None), "·");
}

#[test]
fn format_duration_picks_a_readable_unit() {
    assert_eq!(format_duration(None), "-");
    assert_eq!(format_duration(Some(340)), "340ms");
    assert_eq!(format_duration(Some(1200)), "1.2s");
    assert_eq!(format_duration(Some(90_000)), "1m30s");
}

#[test]
fn format_relative_time_picks_the_widest_unit() {
    assert_eq!(format_relative_time(NOW - 10, NOW), "now");
    assert_eq!(format_relative_time(NOW - 180, NOW), "3m");
    assert_eq!(format_relative_time(NOW - 7200, NOW), "2h");
    assert_eq!(format_relative_time(NOW - 86_400 * 5, NOW), "5d");
    assert_eq!(format_relative_time(NOW - 86_400 * 800, NOW), "2y");
}

#[test]
fn format_relative_time_tolerates_clock_skew() {
    assert_eq!(format_relative_time(NOW + 500, NOW), "now");
}

#[test]
fn shorten_cwd_uses_home_relative_paths() {
    assert_eq!(shorten_cwd("/home/me/repo", Some("/home/me"), 40), "~/repo");
    assert_eq!(shorten_cwd("/home/me", Some("/home/me"), 40), "~");
    assert_eq!(shorten_cwd("/etc", Some("/home/me"), 40), "/etc");
}

#[test]
fn shorten_cwd_keeps_the_leaf_directory() {
    let out = shorten_cwd("/very/long/path/to/the/project", None, 12);
    assert!(out.starts_with('…'));
    assert!(out.ends_with("project"));
    assert!(display_width(&out) <= 12);
}

#[test]
fn shorten_cwd_does_not_split_multibyte_chars() {
    let out = shorten_cwd("/日本語/ディレクトリ/名前", None, 10);
    assert!(display_width(&out) <= 10);
    assert!(out.ends_with("名前"));
}

#[test]
fn columns_for_width_drops_cwd_before_duration() {
    let wide = columns_for_width(120);
    assert!(wide.status && wide.duration && wide.age && wide.cwd);

    let medium = columns_for_width(80);
    assert!(medium.status && medium.duration && medium.age);
    assert!(!medium.cwd);

    let narrow = columns_for_width(40);
    assert!(narrow.status);
    assert!(!narrow.duration && !narrow.age && !narrow.cwd);

    let tiny = columns_for_width(16);
    assert!(!tiny.status && !tiny.duration && !tiny.age && !tiny.cwd);
}

#[test]
fn rows_drop_columns_on_a_narrow_terminal() {
    let mut p = sample();
    p.set_width(40);
    let row = &p.rows()[0];
    // Status and the command itself always survive.
    assert!(!row.status.is_empty());
    assert!(!row.command.is_empty());
    assert!(row.duration.is_empty());
    assert!(row.cwd.is_empty());
}

#[test]
fn empty_history_produces_no_rows_and_no_selection() {
    let p = picker(Vec::new());
    assert_eq!(p.matched(), 0);
    assert!(p.rows().is_empty());
    assert!(p.selected_entry().is_none());
}

fn execution(author: &str, exit_code: i32, when: i64) -> super::super::CommandEvent {
    super::super::CommandEvent {
        id: when,
        command: "cargo test".into(),
        cwd: Some("/repo/src".into()),
        started_at: when,
        duration_ms: Some(2000),
        exit_code: Some(exit_code),
        session_id: Some("session-a".into()),
        hostname: None,
        author: author.into(),
        output: None,
    }
}

#[test]
fn execution_source_keeps_duplicates_and_filters_and_raw_acceptance() {
    let mut p = sample().with_execution_loader(super::super::CommandLedgerMode::Metadata, || {
        Ok(vec![
            execution("robot", 1, NOW),
            execution("human", 0, NOW - 1),
        ])
    });
    assert_eq!(p.total(), 3);
    p.on_key(ctrl('e'));
    assert_eq!(p.total(), 2);
    assert!(p.header().contains("executions"));
    assert!(p.header().contains("robot"));
    p.on_key(key(KeyCode::Down));
    assert_eq!(p.selected_entry().unwrap().when, NOW - 1);
    assert!(p.header().contains("human"));
    assert_eq!(
        p.on_key(key(KeyCode::Tab)),
        PickerAction::Accept("cargo test".into())
    );
    p.on_key(ctrl('s')); // failure
    p.on_key(ctrl('t'));
    p.on_key(ctrl('r')); // session
    p.on_key(key(KeyCode::Char('c')));
    assert_eq!(p.matched(), 1);
    p.on_key(ctrl('e'));
    assert_eq!(p.matched(), 0); // aggregate failure is too quick
    assert_eq!(p.query(), "c");
    assert_eq!(p.on_key(key(KeyCode::Enter)), PickerAction::Noop);
    p.on_key(ctrl('e'));
    assert_eq!(p.matched(), 1);
    assert_eq!(p.selected(), 0);
    assert!(p.header().contains("session"));
    assert_eq!(p.on_key(key(KeyCode::Esc)), PickerAction::Cancel);
}

#[test]
fn execution_source_off_never_loads_and_error_keeps_commands() {
    let mut p = sample().with_execution_loader(super::super::CommandLedgerMode::Off, || {
        panic!("OFF must not load events")
    });
    assert_eq!(p.on_key(ctrl('e')), PickerAction::Noop);
    assert!(!p.help().contains("^E"));
    let mut p = sample().with_execution_loader(super::super::CommandLedgerMode::Output, || {
        anyhow::bail!("synthetic metadata failure")
    });
    assert_eq!(p.total(), 3);
    assert_eq!(p.on_key(ctrl('e')), PickerAction::Noop);
    assert!(p.header().contains("unavailable"));
    assert!(!p.help().contains("^E"));
}

#[test]
fn execution_empty_source_does_not_accept_or_clear_query() {
    let mut p =
        sample().with_execution_loader(super::super::CommandLedgerMode::Metadata, || Ok(vec![]));
    p.on_key(key(KeyCode::Char('z')));
    p.on_key(ctrl('e'));
    assert_eq!(p.total(), 0);
    assert_eq!(p.query(), "z");
    assert_eq!(p.on_key(key(KeyCode::Enter)), PickerAction::Noop);
    assert_eq!(p.on_key(key(KeyCode::Esc)), PickerAction::Cancel);
}

#[test]
fn execution_project_scope_resolves_lazily_and_caches_context() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("child");
    std::fs::create_dir(&cwd).unwrap();
    let mut e = execution("human", 0, NOW);
    e.cwd = Some(cwd.to_string_lossy().into_owned());
    let mut p =
        sample().with_execution_loader(super::super::CommandLedgerMode::Metadata, || Ok(vec![e]));
    p.on_key(ctrl('e'));
    assert!(p.selected_entry().unwrap().context.is_none());
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    p.base.current_project = Some(dir.path().to_string_lossy().into_owned());
    for _ in 0..3 {
        p.on_key(ctrl('r'));
    }
    assert_eq!(p.matched(), 1);
    assert_eq!(p.selected_entry().unwrap().context, p.base.current_project);
    std::fs::remove_dir_all(dir.path().join(".git")).unwrap();
    p.on_key(ctrl('e'));
    p.on_key(ctrl('e'));
    assert_eq!(p.matched(), 1);
}

#[test]
fn execution_render_shows_source_hint_on_narrow_terminal_and_sanitizes_labels() {
    let mut e = execution("人\u{1b}[31m\nrobot", 1, NOW);
    e.command = "echo\t日本語\u{1b}[2J\nraw".into();
    e.cwd = Some("/repo/\u{1b}[2J\nname".into());
    let raw = e.command.clone();
    let mut p =
        sample().with_execution_loader(super::super::CommandLedgerMode::Metadata, || Ok(vec![e]));
    p.on_key(ctrl('e'));
    for width in [20, 40, 80, 120] {
        p.set_width(width);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 8)).unwrap();
        terminal.draw(|frame| draw(frame, &mut p)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(text.contains("^E source"), "width {width}: {text}");
        assert!(text.contains("executions"));
        assert!(!text.chars().any(|c| c.is_control()));
        assert!(!p.rows()[0].command.chars().any(|c| c.is_control()));
    }
    assert_eq!(p.on_key(key(KeyCode::Enter)), PickerAction::Accept(raw));
}
