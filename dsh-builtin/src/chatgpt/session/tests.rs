use super::*;
use serde_json::json;

fn ttl() -> Option<Duration> {
    resolve_ttl(None)
}

fn take(ttl: Option<Duration>, identity: &str, scope: Option<&Path>) -> Claim {
    super::take(ttl, identity, scope, |_| Ok(())).unwrap()
}

fn check(ttl: Option<Duration>, identity: &str, scope: Option<&Path>) -> Continuity {
    super::check(ttl, identity, scope, |_| Ok(())).unwrap()
}

fn manager() -> ConversationManager {
    ConversationManager::new(
        json!({"role": "system", "content": "sys"}),
        json!({"role": "user", "content": "goal"}),
    )
}

/// The store is process-wide, so these run under one lock. Shared with
/// other test modules in this crate that seed the slot.
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Redirect the state home (where the session file lives) for one test.
///
/// `store` now writes a file beside the slot, so without this every test
/// below would read and write the developer's real session file - and a
/// `session_reset` would delete a real conversation. The crate-wide env
/// lock is shared with every other `XDG_STATE_HOME` user; taken after
/// `TEST_LOCK`, an order nothing else reverses. `pub(crate)` because the
/// `commands` tests seed the same process-wide slot.
pub(crate) struct StateHomeGuard {
    _env: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl Drop for StateHomeGuard {
    fn drop(&mut self) {
        // SAFETY: single-threaded under the env lock.
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("XDG_STATE_HOME", value) },
            None => unsafe { std::env::remove_var("XDG_STATE_HOME") },
        }
    }
}

pub(crate) fn isolated_state_home() -> StateHomeGuard {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: single-threaded under the env lock.
    let env = crate::chatgpt::tool::execute::tests::env_lock();
    let previous = std::env::var_os("XDG_STATE_HOME");
    unsafe { std::env::set_var("XDG_STATE_HOME", dir.path()) };
    StateHomeGuard {
        _env: env,
        _dir: dir,
        previous,
    }
}

#[test]
fn rejected_provider_preserves_the_session_in_memory_and_after_restart() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();
    let mut conversation = manager();
    conversation.add_message(json!({"role":"assistant","content":"finished answer"}));
    store(ttl(), conversation, "saved", "sys", None, None);
    let path = crate::config_paths::chat_session_file();
    let original = std::fs::read(&path).unwrap();
    for restart in [false, true] {
        if restart {
            slot().take();
        }
        let refused = super::take(ttl(), "sys", None, |_| Err("wrong provider".into()));
        assert!(matches!(refused, Err(reason) if reason == "wrong provider"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("saved"));
    }
    let Claim::Continued(carried) = take(ttl(), "sys", None) else {
        panic!("the original provider should still resume");
    };
    assert_eq!(carried.manager.buffer[0]["content"], "finished answer");
}

#[test]
fn a_stored_conversation_is_reused_for_the_same_prompt_and_scope() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let scope = PathBuf::from("/tmp/project");
    store(ttl(), manager(), "s1", "sys", Some(scope.clone()), None);

    assert!(matches!(
        take(ttl(), "sys", Some(&scope)),
        Claim::Continued(_)
    ));
    // take() consumes it.
    assert!(matches!(
        take(ttl(), "sys", Some(&scope)),
        Claim::Fresh(None)
    ));
}

#[test]
fn a_changed_system_prompt_starts_a_new_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);
    match take(ttl(), "different", None) {
        Claim::Fresh(Some(reason)) => assert!(reason.contains("prompt")),
        other => panic!("expected a reasoned Fresh claim, got {}", describe(&other)),
    }
}

#[test]
fn a_changed_project_starts_a_new_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(
        ttl(),
        manager(),
        "s1",
        "sys",
        Some(PathBuf::from("/a")),
        None,
    );
    match take(ttl(), "sys", Some(Path::new("/b"))) {
        Claim::Fresh(Some(reason)) => assert!(reason.contains("project changed from /a")),
        other => panic!("expected a reasoned Fresh claim, got {}", describe(&other)),
    }
}

#[test]
fn multiple_simultaneous_mismatches_are_all_named() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(
        ttl(),
        manager(),
        "s1",
        "sys",
        Some(PathBuf::from("/a")),
        None,
    );
    match take(ttl(), "different", Some(Path::new("/b"))) {
        Claim::Fresh(Some(reason)) => {
            assert!(reason.contains("prompt"), "{reason}");
            assert!(reason.contains("project changed from /a"), "{reason}");
        }
        other => panic!("expected a reasoned Fresh claim, got {}", describe(&other)),
    }
}

/// `session.rs` only ever compares the scope it was given; normalizing a
/// directory to its project root (`tool::workspace_root`) happens in the
/// caller. As long as the caller resolves two directories under the same
/// project to the same scope, this layer keeps the conversation.
#[test]
fn a_directory_below_the_project_root_keeps_the_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let project_root = PathBuf::from("/repo");
    store(
        ttl(),
        manager(),
        "s1",
        "sys",
        Some(project_root.clone()),
        None,
    );
    // `cd src` resolves to the same project root, so the caller passes the
    // same scope, and the conversation continues.
    assert!(matches!(
        take(ttl(), "sys", Some(&project_root)),
        Claim::Continued(_)
    ));
}

#[test]
fn a_zero_ttl_disables_carrying_the_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let disabled = resolve_ttl(Some("0".to_string()));
    assert!(disabled.is_none());

    store(disabled, manager(), "s1", "sys", None, None);
    assert!(session_description(disabled).is_none());
    assert!(matches!(take(disabled, "sys", None), Claim::Fresh(None)));
}

/// A follow-up question stays the same conversation, so the id a hook sees
/// has to survive the round trip.
#[test]
fn the_session_id_is_carried_with_the_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "abc123", "sys", None, None);
    match take(ttl(), "sys", None) {
        Claim::Continued(carried) => assert_eq!(carried.id, "abc123"),
        Claim::Fresh(reason) => {
            panic!("expected the conversation to carry, reason: {reason:?}")
        }
    }
}

#[test]
fn peek_does_not_consume_the_session() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "abc123", "sys", None, None);

    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("abc123"));
    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("abc123"));
    assert!(peek_id(ttl(), "other", None).is_none());
    // Still there for the turn that actually claims it.
    assert!(matches!(take(ttl(), "sys", None), Claim::Continued(_)));
}

#[test]
fn reset_reports_whether_it_cleared_anything() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    assert!(!session_reset().unwrap());
    store(ttl(), manager(), "s1", "sys", None, None);
    assert!(session_description(ttl()).is_some());
    assert!(session_reset().unwrap());
    assert!(session_description(ttl()).is_none());
}

/// A margin of tens of seconds, not single digits: `Instant::now()`'s
/// epoch is arbitrary (typically boot time), and a single-digit margin
/// could in principle underflow on a runner whose clock reference point
/// is unusually close to "now" (mirrors the 301s margin used the same way
/// in `chatgpt/mcp/mod.rs`'s tests).
fn seconds_ago(secs: u64) -> Instant {
    Instant::now() - Duration::from_secs(secs)
}

#[test]
fn an_idle_conversation_past_the_ttl_is_not_carried_forward() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    // A conversation stored "in the past" by handing `store` an already-
    // elapsed `stored_at` (as a rewound turn does) is what past-ttl looks
    // like from this module's point of view: `stored_at.elapsed()` grows
    // from whatever instant was recorded, so recording one far enough back
    // simulates having gone idle without a real sleep.
    let ttl = Some(Duration::from_secs(5));
    store(ttl, manager(), "s1", "sys", None, Some(seconds_ago(20)));

    match take(ttl, "sys", None) {
        Claim::Fresh(Some(reason)) => assert!(reason.contains("idle")),
        other => panic!("expected an idle Fresh claim, got {}", describe(&other)),
    }
}

#[test]
fn a_failed_turn_keeps_the_conversation_it_started_from() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);
    let carried = match take(ttl(), "sys", None) {
        Claim::Continued(carried) => carried,
        Claim::Fresh(reason) => {
            panic!("expected the conversation to carry, reason: {reason:?}")
        }
    };
    assert_eq!(carried.manager.buffer.len(), 0);

    // The turn failed and rewound `carried.manager` back to what it was
    // handed (simulated here by reusing the same manager unchanged), then
    // stored it with the carried `stored_at` to keep the idle clock from
    // restarting.
    store(
        ttl(),
        carried.manager,
        "s1",
        "sys",
        None,
        Some(carried.stored_at),
    );

    match take(ttl(), "sys", None) {
        Claim::Continued(carried) => assert_eq!(carried.id, "s1"),
        Claim::Fresh(reason) => {
            panic!("expected the conversation to survive, reason: {reason:?}")
        }
    }
}

#[test]
fn a_rewound_store_does_not_restart_the_idle_clock() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let ttl = Some(Duration::from_secs(30));
    store(ttl, manager(), "s1", "sys", None, Some(seconds_ago(20)));

    let carried = match take(ttl, "sys", None) {
        Claim::Continued(carried) => carried,
        Claim::Fresh(reason) => {
            panic!("expected the conversation to carry, reason: {reason:?}")
        }
    };
    // Rewind: store again with the *carried* `stored_at`, not `Instant::now()`.
    store(
        ttl,
        carried.manager,
        "s1",
        "sys",
        None,
        Some(carried.stored_at),
    );

    // Only ~10s of the 30s ttl should remain - if the clock had restarted,
    // this would still be `Claim::Continued` after the ttl truly elapses,
    // but here we only check that the age reported is close to the
    // original, not reset to ~0.
    let description = session_description(ttl).expect("still carried");
    assert!(
        description.contains("20s old") || description.contains("21s old"),
        "expected the age to reflect the original store, got: {description}"
    );
}

#[test]
fn the_description_names_the_conversation_and_its_remaining_idle_time() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "abc123", "sys", None, None);
    let description = session_description(ttl()).expect("carried");
    assert!(description.contains("abc123"));
    assert!(description.contains("idle for"));
}

#[test]
fn a_stale_session_is_not_described_as_carried() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let ttl = Some(Duration::from_secs(5));
    store(ttl, manager(), "s1", "sys", None, Some(seconds_ago(20)));

    // Something is technically still sitting in the slot, but the next
    // `!` would not continue it - `chat_status` describing it as
    // "carried" would directly contradict what that `!` then does.
    assert!(session_description(ttl).is_none());
}

/// `chat_status` after `AI_CHAT_SESSION_TTL_SECS` is set to `0` used to
/// keep describing whatever was stored while it was still nonzero,
/// making the "carrying is disabled" message it prints for that case
/// unreachable as long as a conversation happened to be present.
#[test]
fn a_disabled_ttl_hides_a_session_that_was_stored_before_it_was_disabled() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);

    assert!(session_description(None).is_none());
}

#[test]
fn a_poisoned_lock_does_not_hide_the_conversation() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);

    let result = std::panic::catch_unwind(|| {
        let _guard = SESSION.lock().unwrap();
        panic!("simulated panic while holding the lock");
    });
    assert!(result.is_err());

    assert!(session_description(ttl()).is_some());
    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("s1"));
    assert!(session_reset().unwrap());
}

fn describe(claim: &Claim) -> &'static str {
    match claim {
        Claim::Continued(_) => "Continued",
        Claim::Fresh(_) => "Fresh",
    }
}

#[test]
fn check_reports_a_matching_conversation_without_consuming_it() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let scope = PathBuf::from("/tmp/project");
    store(ttl(), manager(), "s1", "sys", Some(scope.clone()), None);

    match check(ttl(), "sys", Some(&scope)) {
        Continuity::Continued { id, messages, .. } => {
            assert_eq!(id, "s1");
            assert_eq!(messages, manager().buffer.len());
        }
        Continuity::Fresh { stored, reasons } => {
            panic!("expected Continued, stored={stored} reasons={reasons:?}")
        }
    }
    // Non-destructive: the turn that follows still claims it.
    assert!(matches!(
        take(ttl(), "sys", Some(&scope)),
        Claim::Continued(_)
    ));
}

#[test]
fn check_names_every_reason_a_stored_conversation_would_be_dropped() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(
        ttl(),
        manager(),
        "s1",
        "sys",
        Some(PathBuf::from("/a")),
        None,
    );

    match check(ttl(), "different", Some(Path::new("/b"))) {
        Continuity::Fresh { stored, reasons } => {
            assert!(stored);
            assert!(reasons.iter().any(|r| r.contains("prompt")), "{reasons:?}");
            assert!(
                reasons
                    .iter()
                    .any(|r| r.contains("project changed from /a")),
                "{reasons:?}"
            );
        }
        Continuity::Continued { id, .. } => panic!("expected Fresh, got {id}"),
    }
}

#[test]
fn check_reports_an_empty_slot_and_a_disabled_ttl_as_fresh() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    match check(ttl(), "sys", None) {
        Continuity::Fresh { stored, reasons } => {
            assert!(!stored);
            assert!(reasons.is_empty());
        }
        Continuity::Continued { id, .. } => panic!("expected Fresh, got {id}"),
    }

    store(ttl(), manager(), "s1", "sys", None, None);
    match check(None, "sys", None) {
        Continuity::Fresh { stored, reasons } => {
            assert!(stored);
            assert!(reasons.is_empty());
        }
        Continuity::Continued { id, .. } => panic!("expected Fresh, got {id}"),
    }
}

#[test]
fn expiry_soon_fires_only_inside_the_final_minute() {
    // Far from the deadline: no warning.
    assert!(!expiry_soon(
        Duration::from_secs(1800),
        Instant::now() - Duration::from_secs(100)
    ));
    // Inside the final minute: warn.
    assert!(expiry_soon(
        Duration::from_secs(1800),
        Instant::now() - Duration::from_secs(1790)
    ));
    // Already past the deadline reads as expired, not expiring.
    assert!(!expiry_soon(
        Duration::from_secs(60),
        Instant::now() - Duration::from_secs(120)
    ));
}

/// Simulate a restart by dropping the slot without touching the file:
/// the next turn must continue where the previous shell left off.
#[test]
fn a_stored_conversation_survives_a_restart_via_the_session_file() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let mut stored = manager();
    stored.add_message(json!({"role": "user", "content": "follow-up context"}));
    store(ttl(), stored, "restart-1", "sys", None, None);
    // The restart: memory is gone, the file is not.
    slot().take();
    assert!(slot().is_none());

    match take(ttl(), "sys", None) {
        Claim::Continued(carried) => {
            assert_eq!(carried.id, "restart-1");
            assert_eq!(carried.manager.buffer.len(), 1);
        }
        Claim::Fresh(reason) => {
            panic!("expected the file conversation to carry, reason: {reason:?}")
        }
    }
}

/// Claiming is destructive across both layers: once a turn owns the
/// conversation, a second `take` finds nothing anywhere.
#[test]
fn claiming_a_restored_conversation_drops_the_file_copy() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);
    slot().take();
    assert!(matches!(take(ttl(), "sys", None), Claim::Continued(_)));
    assert!(!crate::config_paths::chat_session_file().is_file());
    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
}

/// Non-destructive readers see through a restart too.
#[test]
fn check_peek_and_description_see_a_restored_session() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "abc123", "sys", None, None);
    slot().take();

    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("abc123"));
    assert!(matches!(
        check(ttl(), "sys", None),
        Continuity::Continued { id, .. } if id == "abc123"
    ));
    let description = session_description(ttl()).expect("restored session described");
    assert!(description.contains("abc123"), "{description}");
}

/// An expired file is a fresh start, not a resurrection.
#[test]
fn an_expired_file_is_not_continued() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let ttl = Some(Duration::from_secs(5));
    store(ttl, manager(), "s1", "sys", None, Some(seconds_ago(20)));
    slot().take();

    match take(ttl, "sys", None) {
        Claim::Fresh(Some(reason)) => assert!(reason.contains("idle"), "{reason}"),
        other => panic!("expected an idle Fresh claim, got {}", describe(&other)),
    }
}

/// Garbage on disk is a fresh start, never a crash.
#[test]
fn a_corrupt_session_file_is_ignored() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    let path = crate::config_paths::chat_session_file();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ not json").unwrap();

    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
    assert!(session_description(ttl()).is_none());
}

/// A version from the future is left alone, not guessed at.
#[test]
fn an_unknown_session_version_is_ignored() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);
    let path = crate::config_paths::chat_session_file();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"version\":1"), "{text}");
    std::fs::write(&path, text.replace("\"version\":1", "\"version\":99")).unwrap();
    slot().take();

    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
}

/// Reset clears both layers: nothing survives anywhere.
#[test]
fn reset_clears_the_session_file() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();

    store(ttl(), manager(), "s1", "sys", None, None);
    assert!(crate::config_paths::chat_session_file().is_file());
    assert!(session_reset().unwrap());
    assert!(!crate::config_paths::chat_session_file().is_file());
    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
}

#[test]
fn responses_native_continuation_survives_restart_compaction_and_clone() {
    let _lock = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();
    let native = json!({"identity":{"provider":"chatgpt_subscription","account":"mock-account","model":"mock-model"},"output":[{"type":"reasoning","encrypted_content":"mock-opaque"},{"type":"function_call","namespace":"doge_shell","name":"search","call_id":"mock-call","arguments":"{\"query\":\"x\"}"}]});
    let mut conversation = manager();
    conversation.provider_scope = Some("mock-provider-scope".into());
    conversation.add_message(json!({"role":"assistant","content":"interim","tool_calls":[{"id":"mock-call","type":"function","function":{"name":"search","arguments":"{\"query\":\"x\"}"}}],"_dsh_responses":native}));
    conversation.add_message(
        json!({"role":"tool","tool_call_id":"mock-call","content":"result".repeat(2000)}),
    );
    for n in 0..20 {
        conversation.add_message(json!({"role":"user","content":format!("next {n}")}));
        conversation.add_message(json!({"role":"assistant","content":"answer"}));
    }
    assert!(conversation.compact_buffer() > 0);
    assert_eq!(conversation.buffer[0]["_dsh_responses"], native);
    let serialized = serde_json::to_string(&conversation).unwrap();
    let copied: ConversationManager = serde_json::from_str(&serialized).unwrap();
    assert_eq!(copied.buffer[0]["_dsh_responses"], native);
    store(ttl(), conversation, "mock-session", "identity", None, None);
    *slot() = None;
    let restored = read_persisted().expect("persisted Responses history");
    assert_eq!(restored.manager.buffer[0]["_dsh_responses"], native);
    assert_eq!(
        restored.manager.provider_scope.as_deref(),
        Some("mock-provider-scope")
    );
    session_reset().unwrap();
}

#[test]
fn summary_keeps_account_binding_after_all_original_output_is_removed() {
    let mut conversation = manager();
    conversation.provider_scope = Some("account-A-model".into());
    conversation.add_message(json!({"role":"assistant","content":"old"}));
    conversation.summary = Some("summary of account A".into());
    conversation.drop_buffer_prefix(1);
    assert!(conversation.buffer.is_empty());
    let restored: ConversationManager =
        serde_json::from_str(&serde_json::to_string(&conversation).unwrap()).unwrap();
    assert!(restored.check_provider("account-B-model").is_err());
    assert!(restored.check_provider("account-A-model").is_ok());
}

/// Restore the process-wide foreground mode even if a worker test panics.
struct BackgroundModeGuard;
impl Drop for BackgroundModeGuard {
    fn drop(&mut self) {
        *slot() = None;
        BACKGROUND_SESSION.store(false, Ordering::SeqCst);
    }
}

#[test]
fn background_snapshot_is_non_destructive_and_rejects_invalid_imports() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();
    store(ttl(), manager(), "foreground", "sys", None, None);
    let path = crate::config_paths::chat_session_file();
    let original = std::fs::read(&path).unwrap();
    let snapshot = background_session_snapshot().unwrap();
    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("foreground"));
    *slot() = None; // Restart fallback must also clone without consuming disk.
    let disk_snapshot = background_session_snapshot().unwrap();
    assert_eq!(disk_snapshot["manager"], snapshot["manager"]);
    assert!(slot().is_none());
    for invalid in [
        json!({}),
        {
            let mut value = snapshot.clone();
            value["version"] = json!(99);
            value
        },
        {
            let mut value = snapshot.clone();
            value["manager"]["pinned_messages"] = json!([]);
            value
        },
    ] {
        assert!(enter_background_session("task", Some(invalid)).is_err());
        assert!(!BACKGROUND_SESSION.load(Ordering::SeqCst));
    }
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert!(matches!(take(ttl(), "sys", None), Claim::Continued(_)));
    session_reset().unwrap();
}

#[test]
fn background_import_and_all_session_operations_leave_foreground_file_untouched() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();
    store(ttl(), manager(), "foreground", "sys", None, None);
    let snapshot = background_session_snapshot().unwrap();
    let path = crate::config_paths::chat_session_file();
    let original = std::fs::read(&path).unwrap();
    let _mode = BackgroundModeGuard;
    enter_background_session("task-1", Some(snapshot)).unwrap();
    assert_eq!(
        peek_id(ttl(), "sys", None).as_deref(),
        Some("background:task-1")
    );
    assert!(enter_background_session("task-2", None).is_err());
    let Claim::Continued(carried) = take(ttl(), "sys", None) else {
        panic!("imported conversation must continue")
    };
    store(ttl(), carried.manager, &carried.id, "sys", None, None);
    assert!(session_reset().unwrap());
    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn empty_background_snapshot_never_resumes_foreground_disk_and_preserves_claim_checks() {
    let _guard = TEST_LOCK.lock().unwrap();
    let _state = isolated_state_home();
    session_reset().unwrap();
    store(ttl(), manager(), "foreground", "sys", None, None);
    let path = crate::config_paths::chat_session_file();
    let original = std::fs::read(&path).unwrap();
    let mut expired = background_session_snapshot().unwrap();
    expired["stored_at_unix_secs"] = json!(now_unix_secs().saturating_sub(60));
    let _mode = BackgroundModeGuard;
    enter_background_session("fresh", None).unwrap();
    assert!(matches!(take(ttl(), "sys", None), Claim::Fresh(None)));
    // Import age is not refreshed: ordinary claims still enforce TTL.
    BACKGROUND_SESSION.store(false, Ordering::SeqCst);
    enter_background_session("expired", Some(expired)).unwrap();
    assert!(matches!(
        take(Some(Duration::from_secs(1)), "sys", None),
        Claim::Fresh(Some(_))
    ));
    assert_eq!(std::fs::read(path).unwrap(), original);
}

#[test]
fn stability_failed_reset_does_not_revive_disk_copy() {
    let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _state = isolated_state_home();
    session_reset().unwrap();
    store(ttl(), manager(), "old", "sys", None, None);
    let path = crate::config_paths::chat_session_file();
    let backup = path.with_extension("backup");
    std::fs::rename(&path, &backup).unwrap();
    std::fs::create_dir(&path).unwrap();
    let result = session_reset();
    std::fs::remove_dir(&path).unwrap();
    std::fs::rename(&backup, &path).unwrap();
    let next = take(ttl(), "sys", None);
    assert!(result.is_err());
    assert!(matches!(next, Claim::Fresh(None)));
    assert!(path.is_file());
    store(ttl(), manager(), "new", "sys", None, None);
    slot().take();
    assert_eq!(peek_id(ttl(), "sys", None).as_deref(), Some("new"));
    session_reset().unwrap();
}
