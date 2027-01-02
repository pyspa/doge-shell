use super::*;

fn history_at(dir: &std::path::Path) -> History {
    let mut history = History::new();
    history.db = Some(Db::new(dir.join("history.db")).unwrap());
    history
}

#[test]
fn explicit_search_during_startup_includes_local_commands_before_and_after_schema_creation()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.db");
    std::fs::File::create(&path)?;
    let reader = Db::open_read_only(&path)?;
    let mut startup = History::new_for_startup();
    startup.write_batch(vec![("overlap".into(), 3), ("local".into(), 4)])?;
    let query = HistoryQuery::default();
    let entries = |rows: Vec<Entry>| {
        rows.into_iter()
            .map(|e| (e.entry, e.count))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        entries(startup.search_during_startup(&reader, &query)?),
        [("local".into(), 1), ("overlap".into(), 1)]
    );
    let mut saved = history_at(dir.path());
    saved.write_batch(vec![("old".into(), 1), ("overlap".into(), 2)])?;
    assert_eq!(
        entries(startup.search_during_startup(&reader, &query)?),
        [
            ("local".into(), 1),
            ("overlap".into(), 2),
            ("old".into(), 1)
        ]
    );
    // An absent local baseline must not make a limited search decode older rows.
    saved.db.as_ref().unwrap().get_connection().execute(
        "UPDATE command_history SET duration_ms = 'malformed' WHERE command = 'old'",
        [],
    )?;
    saved.write_batch(vec![("valid recent".into(), 5)])?;
    let limited = HistoryQuery {
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(
        startup.search_during_startup(&reader, &limited)?[0].entry,
        "valid recent"
    );
    Ok(())
}

#[test]
fn explicit_search_while_another_session_holds_the_write_lock_counts_each_occurrence_once()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut history = history_at(dir.path());
    history.write_batch(vec![
        ("old".into(), 1),
        ("old".into(), 1),
        ("recent".into(), 2),
    ])?;
    history.load_recent(1)?;
    history.start_background_writer();
    let mut other = rusqlite::Connection::open(dir.path().join("history.db"))?;
    let lock = other.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    history.write_batch(vec![
        ("old".into(), 3),
        ("new".into(), 3),
        ("old".into(), 3),
    ])?;
    history.record_outcome(
        "old",
        HistoryMetadata {
            exit_code: Some(7),
            ..Default::default()
        },
    )?;

    let query = HistoryQuery {
        limit: Some(2),
        ..Default::default()
    };
    let summarize = |rows: Vec<Entry>| {
        rows.into_iter()
            .map(|e| (e.entry, e.count, e.exit_code))
            .collect::<Vec<_>>()
    };
    let expected = [("old".into(), 4, Some(7)), ("new".into(), 1, None)];
    assert_eq!(summarize(history.search_all_entries(&query)?), expected);
    lock.rollback()?;
    history.flush_writer()?;
    // A reader waiting for the writer would have forced its writes to time out.
    assert_eq!(
        other.query_row(
            "SELECT count FROM command_history WHERE command='old'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        4
    );
    assert_eq!(summarize(history.search_all_entries(&query)?), expected);
    Ok(())
}

#[test]
fn explicit_search_clones_observe_each_receipt_without_consuming_it_for_each_other() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut first = history_at(dir.path());
    first.start_background_writer();
    let mut other = rusqlite::Connection::open(dir.path().join("history.db"))?;
    let lock = other.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    first.write_batch(vec![("both".into(), 1)])?;
    let mut second = first.clone();
    first.start_background_writer();
    assert!(Arc::ptr_eq(
        &first.writer_snapshot.as_ref().unwrap().commit,
        &second.writer_snapshot.as_ref().unwrap().commit
    ));
    let query = HistoryQuery::default();
    assert_eq!(second.search_all_entries(&query)?[0].count, 1);
    lock.rollback()?;
    second.flush_writer()?;
    assert_eq!(first.search_all_entries(&query)?[0].count, 1);
    // The two handles now submit different batches with the same local sequence ID.
    first.write_batch(vec![("both".into(), 2)])?;
    second.write_batch(vec![("both".into(), 3)])?;
    first.flush_writer()?;
    for history in [&mut first, &mut second] {
        assert_eq!(history.search_all_entries(&query)?[0].count, 3);
        assert!(history.pending_persistence.is_empty());
    }
    Ok(())
}

#[test]
fn explicit_search_reads_beyond_the_live_window_and_observes_new_writes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut history = history_at(dir.path());
    history.write_batch(vec![("old unique".into(), 1), ("recent".into(), 2)])?;
    history.load_recent(1)?;
    history.start_background_writer();
    history.write_batch(vec![("queued".into(), 3)])?;
    let query = HistoryQuery {
        text: Some("old unique".into()),
        limit: Some(1),
        ..Default::default()
    };
    assert!(history.search_entries(&query).is_empty());
    assert_eq!(history.search_all_entries(&query)?[0].entry, "old unique");
    let all = history.search_all_entries(&HistoryQuery::default())?;
    assert_eq!(
        all.iter().map(|e| e.entry.as_str()).collect::<Vec<_>>(),
        ["queued", "recent", "old unique"]
    );
    assert_eq!(all[0].count, 1);
    Ok(())
}

#[test]
fn explicit_search_merges_failed_writes_before_filtering_and_limiting() -> Result<()> {
    for background in [false, true] {
        let dir = tempfile::tempdir()?;
        let mut history = history_at(dir.path());
        history.write_batch(vec![
            ("same".into(), 1),
            ("same".into(), 2),
            ("other".into(), 3),
        ])?;
        history.load_recent(1)?;
        let db = history.db.clone().unwrap();
        db.get_connection().execute_batch(
            "CREATE TRIGGER refuse_insert BEFORE INSERT ON command_history BEGIN SELECT RAISE(ABORT, 'fixture'); END;
             CREATE TRIGGER refuse_update BEFORE UPDATE ON command_history BEGIN SELECT RAISE(ABORT, 'fixture'); END;")?;
        if background {
            history.start_background_writer();
        }
        let write = history.write_batch(vec![("same".into(), 4), ("new".into(), 4)]);
        assert_eq!(write.is_ok(), background);
        history.record_outcome(
            "same",
            HistoryMetadata {
                exit_code: Some(9),
                ..Default::default()
            },
        )?;
        let query = HistoryQuery {
            status: HistoryStatusFilter::Failure,
            limit: Some(1),
            ..Default::default()
        };
        let failed = history.search_all_entries(&query)?;
        assert_eq!(failed.len(), 1);
        assert_eq!(
            (
                failed[0].entry.as_str(),
                failed[0].count,
                failed[0].exit_code
            ),
            ("same", 3, Some(9))
        );
        let all = history.search_all_entries(&HistoryQuery::default())?;
        assert_eq!(
            all.iter().map(|e| e.entry.as_str()).collect::<Vec<_>>(),
            ["new", "same", "other"]
        );
    }
    Ok(())
}

#[test]
fn event_query_missing_context_and_limit_follow_entry_matcher() {
    let dir = tempfile::tempdir().unwrap();
    let history = history_at(dir.path());
    let conn = history.db.as_ref().unwrap().get_connection();
    conn.execute(
        "INSERT INTO command_events(command, started_at, author) VALUES ('missing %_ÉCHO', 1, 'agent-x')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO command_events(command, started_at, author, cwd, session_id, exit_code, duration_ms)
         VALUES ('present %_ÉCHO', 2, 'agent-x', '/fixture', 'session', 0, 5)",
        [],
    ).unwrap();
    drop(conn);
    for scope in [
        HistoryScope::Cwd,
        HistoryScope::Session,
        HistoryScope::Project,
    ] {
        let query = HistoryQuery {
            scope,
            text: Some("%_écho".into()),
            limit: Some(1),
            ..Default::default()
        };
        let events = history
            .search_command_events(Some("agent-x"), &query)
            .unwrap();
        assert_eq!(events.len(), 1, "{scope:?}");
        assert_eq!(events[0].command, "missing %_ÉCHO", "{scope:?}");
    }
    let query = HistoryQuery {
        text: Some("%_écho".into()),
        limit: Some(0),
        ..Default::default()
    };
    assert!(
        history
            .search_command_events(None, &query)
            .unwrap()
            .is_empty()
    );
    assert!(history.command_events(None, 0).unwrap().is_empty());
    let query = HistoryQuery {
        text: Some("%_écho".into()),
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(
        history.search_command_events(None, &query).unwrap()[0].command,
        "present %_ÉCHO"
    );
}

#[test]
fn event_project_uses_current_markers_and_exact_context_strings() {
    let dir = tempfile::tempdir().unwrap();
    let history = history_at(dir.path());
    // Bound marker lookup inside the fixture, regardless of ancestor repositories.
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let repo = dir.path().join("repo");
    let nested = repo.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    // Worktree/submodule .git files use the same marker semantics as directories.
    std::fs::create_dir(repo.join("metadata")).unwrap();
    std::fs::write(repo.join("metadata/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(repo.join(".git"), "gitdir: metadata\n").unwrap();
    let cwd = nested.to_string_lossy().into_owned();
    let root = repo.to_string_lossy().into_owned();
    let conn = history.db.as_ref().unwrap().get_connection();
    for time in 1..=2 {
        conn.execute(
            "INSERT INTO command_events(command, started_at, author, cwd) VALUES ('synthetic event', ?1, 'agent-x', ?2)",
            rusqlite::params![time, cwd],
        ).unwrap();
    }
    drop(conn);
    let mut query = HistoryQuery {
        scope: HistoryScope::Project,
        current_project: Some(root.clone()),
        limit: Some(10),
        ..Default::default()
    };
    assert_eq!(
        history
            .search_command_events(Some("all"), &query)
            .unwrap()
            .len(),
        2
    );
    query.current_project = Some(format!("{root}/"));
    assert!(
        history
            .search_command_events(None, &query)
            .unwrap()
            .is_empty()
    );
    // No historical project snapshot exists: removing the marker changes classification.
    std::fs::remove_file(repo.join(".git")).unwrap();
    query.current_project = Some(root);
    assert!(
        history
            .search_command_events(None, &query)
            .unwrap()
            .is_empty()
    );
    query.current_project = Some(dir.path().to_string_lossy().into_owned());
    assert_eq!(
        history.search_command_events(None, &query).unwrap().len(),
        2
    );
}

#[test]
fn external_events_preserve_local_outcomes_and_remain_in_the_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let mut history = history_at(dir.path());
    let now = chrono::Utc::now().timestamp();
    let command = "cargo test";
    history
        .write_batch(vec![(command.to_string(), now)])
        .unwrap();
    let local = super::HistoryMetadata {
        started_at: now,
        exit_code: Some(0),
        duration_ms: Some(100),
        cwd: Some("/local".into()),
        session_id: Some("local".into()),
        hostname: None,
        author: "human".into(),
        output: None,
        ledger_mode: super::CommandLedgerMode::Off,
    };
    for started_at in [now + 5, now, now - 10] {
        history
            .record_external_event(CommandEvent {
                id: 0,
                command: command.into(),
                author: "builder".into(),
                started_at,
                exit_code: Some(7),
                cwd: Some("/other".into()),
                duration_ms: None,
                output: None,
                hostname: None,
                session_id: None,
            })
            .unwrap();
        if started_at > now {
            history.record_outcome(command, local.clone()).unwrap();
        }
    }
    let events = history.command_events(Some("builder"), 10).unwrap();
    assert_eq!(
        events.iter().map(|e| e.started_at).collect::<Vec<_>>(),
        [now + 5, now, now - 10]
    );
    history.load().unwrap();
    let entry = history.iter().next().unwrap();
    assert_eq!(
        (entry.when, entry.exit_code, entry.cwd.as_deref()),
        (now, Some(0), Some("/local"))
    );
}

#[test]
fn pending_success_hides_saved_failure_before_filtering_with_ledger_off() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut history = history_at(dir.path());
    let outcome = |code| HistoryMetadata {
        exit_code: Some(code),
        ledger_mode: CommandLedgerMode::Off,
        ..Default::default()
    };
    for (name, when) in [("cargo build", 10), ("cargo test", 11)] {
        history.write_batch(vec![(name.into(), when)])?;
        history.record_outcome(name, outcome(101))?;
    }
    history.start_background_writer();
    let mut other = rusqlite::Connection::open(dir.path().join("history.db"))?;
    let lock = other.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    history.write_batch(vec![("cargo test".into(), 12)])?;
    history.record_outcome("cargo test", outcome(0))?;

    let mut query = HistoryQuery {
        time_range: Some(10..=12),
        exit_code: Some(101),
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(history.search_all_entries(&query)?[0].entry, "cargo build");
    query.exit_code = Some(0);
    let rows = history.search_all_entries(&query)?;
    assert_eq!(rows[0].entry, "cargo test");
    assert_eq!((rows[0].when, rows[0].count), (12, 2));
    lock.rollback()?;
    history.flush_writer()?;
    assert_eq!(history.search_all_entries(&query)?[0].when, 12);
    assert!(
        history
            .search_command_events(Some("all"), &HistoryQuery::default())?
            .is_empty()
    );
    Ok(())
}

#[test]
fn event_time_range_and_exit_are_inclusive_before_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let history = history_at(dir.path());
    history
        .db
        .as_ref()
        .unwrap()
        .get_connection()
        .execute_batch(
            "INSERT INTO command_events(command, started_at, author, exit_code) VALUES
         ('cargo', 9, 'human', 101), ('cargo', 10, 'human', 101),
         ('cargo', 11, 'human', 0), ('cargo', 12, 'human', NULL),
         ('cargo', 13, 'human', 101);",
        )?;
    let mut query = HistoryQuery {
        time_range: Some(10..=12),
        exit_code: Some(101),
        limit: Some(1),
        ..Default::default()
    };
    assert_eq!(
        history.search_command_events(Some("all"), &query)?[0].started_at,
        10
    );
    query.limit = None;
    assert_eq!(history.search_command_events(Some("all"), &query)?.len(), 1);
    query.exit_code = Some(0);
    assert_eq!(
        history.search_command_events(Some("human"), &query)?[0].started_at,
        11
    );
    query.status = HistoryStatusFilter::Failure;
    assert!(
        history
            .search_command_events(Some("human"), &query)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn saved_filters_keep_boundaries_unicode_and_author() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut history = history_at(dir.path());
    {
        let conn = history.db.as_ref().unwrap().get_connection();
        for (name, time, code) in [
            ("old", 9, 1),
            ("Kelvin", 10, 1),
            ("success", 11, 0),
            ("future", 12, 1),
        ] {
            for (table, stamp) in [
                ("command_history", "timestamp"),
                ("command_events", "started_at"),
            ] {
                conn.execute(&format!("INSERT INTO {table} (command,{stamp},exit_code,cwd,duration_ms,is_command) VALUES (?1,?2,?3,?4,100,1)"),
                    rusqlite::params![name,time,code,"/a'b"])?;
            }
        }
    }
    let mut query = HistoryQuery {
        time_range: Some(10..=11),
        scope: HistoryScope::Cwd,
        current_cwd: Some("/a'b".into()),
        min_duration_ms: Some(100),
        status: HistoryStatusFilter::Failure,
        limit: Some(1),
        ..Default::default()
    };
    for text in [None, Some("kelvin".to_owned())] {
        query.text = text;
        assert_eq!(history.search_all_entries(&query)?[0].entry, "Kelvin");
        assert_eq!(
            history.search_command_events(Some("human"), &query)?[0].command,
            "Kelvin"
        );
    }
    query.exit_code = Some(2);
    assert!(history.search_all_entries(&query)?.is_empty());
    assert!(history.search_command_events(None, &query)?.is_empty());
    Ok(())
}
