//! Command timing statistics module for dsh
//!
//! Provides structures and functions for tracking command execution statistics.
//! This module is used by both the REPL (for recording) and the timing builtin command (for display).

use chrono::{DateTime, Duration, Utc};
pub use dsh_builtin::command_timing::CommandStats;
use dsh_builtin::command_timing::CommandTiming as StoredTiming;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use tracing::{debug, warn};

pub const TIMING_SAVE_INTERVAL: StdDuration = StdDuration::from_secs(5);
pub const TIMING_SAVE_RECORD_THRESHOLD: u64 = 10;

/// Container for all command timing statistics
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CommandTiming {
    /// Statistics indexed by command name
    pub stats: HashMap<String, CommandStats>,
    /// Timestamp of when statistics started being collected
    pub collection_started: Option<DateTime<Utc>>,
    /// Flag to track if there are unsaved changes
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    dirty_records: u64,
    #[serde(skip)]
    last_saved_at: Option<Instant>,
    /// Monotonic in-memory revision used to acknowledge background snapshots
    /// without clearing records added while a file write was in flight.
    #[serde(skip)]
    generation: u64,
    /// File identity and reset epoch are process-local coordination state and
    /// are deliberately excluded from the persisted JSON format.
    #[serde(skip)]
    storage_path: Option<PathBuf>,
    #[serde(skip)]
    reset_epoch: u64,
    /// A failed initial read must never let a partial session replace the file.
    #[serde(skip)]
    storage_load_failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimingWriteOutcome {
    Written,
    SupersededByReset,
}

#[derive(Debug, Clone)]
pub(crate) struct CommandTimingSnapshot {
    timing: CommandTiming,
    generation: u64,
    dirty_records: u64,
}

impl CommandTimingSnapshot {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn dirty_records(&self) -> u64 {
        self.dirty_records
    }

    pub(crate) fn write_to_file(&self, path: &PathBuf) -> std::io::Result<TimingWriteOutcome> {
        self.timing.write_payload(path)
    }
}

impl CommandTiming {
    /// Create a new empty CommandTiming instance
    pub fn new() -> Self {
        Self {
            stats: HashMap::new(),
            collection_started: Some(Utc::now()),
            dirty: false,
            dirty_records: 0,
            last_saved_at: Some(Instant::now()),
            generation: 0,
            storage_path: None,
            reset_epoch: 0,
            storage_load_failed: false,
        }
    }

    pub(crate) fn new_for_path(path: PathBuf) -> Self {
        let mut timing = Self::new();
        timing.attach_storage_path(path);
        timing
    }

    fn attach_storage_path(&mut self, path: PathBuf) {
        self.reset_epoch = dsh_builtin::command_timing::timing_reset_epoch(&path);
        self.storage_path = Some(path);
    }

    /// Automatic writes must use the store selected at startup. A private
    /// session never attaches a backing file.
    pub(crate) fn storage_path(&self) -> Option<PathBuf> {
        self.storage_path.clone()
    }

    fn try_load_from_file(path: &Path) -> std::io::Result<Option<Self>> {
        let mut timing = Self::new_for_path(path.to_owned());
        let Some(data) = StoredTiming::try_load_from_file(path)? else {
            return Ok(None);
        };
        timing.stats = data.stats;
        timing.collection_started = data.collection_started;
        Ok(Some(timing))
    }

    pub fn load_from_file(path: &PathBuf) -> Option<Self> {
        Self::try_load_from_file(path).unwrap_or_else(|err| {
            warn!("Failed to load command timing from {path:?}: {err}");
            None
        })
    }

    fn open_storage(path: PathBuf) -> Self {
        match Self::try_load_from_file(&path) {
            Ok(Some(timing)) => timing,
            Ok(None) => Self::new_for_path(path),
            Err(err) => {
                warn!("Cannot load {path:?}, timing saves disabled until reset: {err}");
                let mut timing = Self::new_for_path(path);
                timing.storage_load_failed = true;
                timing
            }
        }
    }

    /// Save timing data to a file
    pub fn save_to_file(&mut self, path: &PathBuf) -> std::io::Result<()> {
        self.reconcile_storage_reset(path);
        if !self.dirty {
            return Ok(());
        }

        match self.write_payload(path)? {
            TimingWriteOutcome::Written => {
                self.mark_clean();
                debug!("Saved command timing to {:?}", path);
            }
            TimingWriteOutcome::SupersededByReset => self.reconcile_storage_reset(path),
        }
        Ok(())
    }

    fn write_payload(&self, path: &PathBuf) -> std::io::Result<TimingWriteOutcome> {
        if self.storage_load_failed {
            return Err(std::io::Error::other(
                "timing file was not loaded, refusing to overwrite it",
            ));
        }
        let expected_epoch = if self.storage_path.as_ref() == Some(path) {
            self.reset_epoch
        } else {
            dsh_builtin::command_timing::timing_reset_epoch(path)
        };
        let written =
            dsh_builtin::command_timing::write_timing_json_if_epoch(path, self, expected_epoch)?;
        Ok(if written {
            TimingWriteOutcome::Written
        } else {
            TimingWriteOutcome::SupersededByReset
        })
    }

    /// Save timing data only when the debounce interval or record threshold is reached.
    pub fn save_to_file_if_due(&mut self, path: &PathBuf) -> std::io::Result<bool> {
        if !self.dirty {
            return Ok(false);
        }

        let interval_elapsed = self
            .last_saved_at
            .is_none_or(|last_saved| last_saved.elapsed() >= TIMING_SAVE_INTERVAL);
        let threshold_reached = self.dirty_records >= TIMING_SAVE_RECORD_THRESHOLD;

        if interval_elapsed || threshold_reached {
            self.save_to_file(path)?;
            return Ok(true);
        }

        Ok(false)
    }

    /// Force save regardless of dirty flag
    pub fn force_save(&mut self, path: &PathBuf) -> std::io::Result<()> {
        self.reconcile_storage_reset(path);
        match self.write_payload(path)? {
            TimingWriteOutcome::Written => {
                self.mark_clean();
                debug!("Force saved command timing to {:?}", path);
            }
            TimingWriteOutcome::SupersededByReset => self.reconcile_storage_reset(path),
        }
        Ok(())
    }

    pub(crate) fn background_snapshot_if_due(&mut self) -> Option<CommandTimingSnapshot> {
        self.reconcile_configured_storage();
        if !self.dirty || self.storage_load_failed {
            return None;
        }
        let interval_elapsed = self
            .last_saved_at
            .is_none_or(|last_saved| last_saved.elapsed() >= TIMING_SAVE_INTERVAL);
        let threshold_reached = self.dirty_records >= TIMING_SAVE_RECORD_THRESHOLD;
        (interval_elapsed || threshold_reached).then(|| self.background_snapshot())
    }

    fn background_snapshot(&self) -> CommandTimingSnapshot {
        CommandTimingSnapshot {
            timing: self.clone(),
            generation: self.generation,
            dirty_records: self.dirty_records,
        }
    }

    pub(crate) fn reconcile_configured_storage(&mut self) {
        if let Some(path) = self.storage_path.clone() {
            self.reconcile_storage_reset(&path);
        }
    }

    fn reconcile_storage_reset(&mut self, path: &PathBuf) {
        let current_epoch = dsh_builtin::command_timing::timing_reset_epoch(path);
        if self.storage_path.as_ref() != Some(path) {
            self.storage_path = Some(path.clone());
            self.reset_epoch = current_epoch;
            return;
        }
        if self.reset_epoch == current_epoch {
            return;
        }

        self.storage_load_failed = false;
        self.stats.clear();
        self.collection_started = Some(Utc::now());
        self.dirty = false;
        self.dirty_records = 0;
        self.last_saved_at = Some(Instant::now());
        self.generation = self.generation.wrapping_add(1);
        self.reset_epoch = current_epoch;
    }

    pub(crate) fn acknowledge_background_save(
        &mut self,
        generation: u64,
        saved_dirty_records: u64,
    ) {
        self.last_saved_at = Some(Instant::now());
        if self.generation == generation {
            self.dirty = false;
            self.dirty_records = 0;
        } else {
            self.dirty_records = self.dirty_records.saturating_sub(saved_dirty_records);
        }
    }

    /// Record a command execution
    pub fn record(&mut self, command: &str, exit_code: i32, duration: StdDuration) {
        let duration_ms = duration.as_millis() as u64;
        let success = exit_code == 0;

        if let Some(stats) = self.stats.get_mut(command) {
            stats.record(duration_ms, success);
        } else {
            self.stats.insert(
                command.to_string(),
                CommandStats::new(command.to_string(), duration_ms, success),
            );
        }
        self.mark_dirty();
    }

    /// Check if there are unsaved changes
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn mark_clean(&mut self) {
        self.dirty = false;
        self.dirty_records = 0;
        self.last_saved_at = Some(Instant::now());
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.dirty_records = self.dirty_records.saturating_add(1);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Get the top N slowest commands by average duration
    pub fn top_slowest(&self, n: usize) -> Vec<&CommandStats> {
        let mut sorted: Vec<_> = self.stats.values().collect();
        sorted.sort_by_key(|b| std::cmp::Reverse(b.average_duration_ms()));
        sorted.into_iter().take(n).collect()
    }

    /// Get the top N most frequently called commands
    pub fn top_frequent(&self, n: usize) -> Vec<&CommandStats> {
        let mut sorted: Vec<_> = self.stats.values().collect();
        sorted.sort_by_key(|stat| std::cmp::Reverse(stat.total_calls));
        sorted.into_iter().take(n).collect()
    }

    /// Get commands that failed recently (within the last N hours)
    pub fn recent_failures(&self, hours: i64) -> Vec<&CommandStats> {
        let cutoff = Utc::now() - Duration::hours(hours);
        self.stats
            .values()
            .filter(|s| s.failures > 0 && s.last_executed > cutoff)
            .collect()
    }

    /// Get statistics for a specific command
    pub fn get(&self, command: &str) -> Option<&CommandStats> {
        self.stats.get(command)
    }

    /// Clear all statistics
    pub fn clear(&mut self) {
        self.stats.clear();
        self.collection_started = Some(Utc::now());
        self.mark_dirty();
    }

    /// Purge old entries (older than N days)
    pub fn purge_old_entries(&mut self, days: i64) {
        let cutoff = Utc::now() - Duration::days(days);
        let before = self.stats.len();
        self.stats.retain(|_, v| v.last_executed > cutoff);
        if self.stats.len() != before {
            self.mark_dirty();
        }
    }
}

/// Extract the base command name from a full command line
pub fn extract_command_name(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Split by whitespace and get the first token
    let first_token = trimmed.split_whitespace().next()?;

    // Handle paths (e.g., /usr/bin/ls -> ls, ./script.sh -> script.sh)
    let command = first_token.rsplit('/').next().unwrap_or(first_token);

    // Ignore empty commands or commands starting with special characters
    if command.is_empty() || command.starts_with('!') || command.starts_with('?') {
        return None;
    }

    Some(command.to_string())
}

/// Get the path to the timing data file.
///
/// Delegates to `dsh_builtin::command_timing`, which every other read/write
/// of `timing.json` in this file already goes through (`timing_reset_epoch`,
/// `write_timing_json_if_epoch`, `StoredTiming::try_load_from_file`) - keeping a
/// second `xdg::BaseDirectories` resolution here let the two drift apart
/// silently if either one's prefix or filename ever changed.
pub fn get_timing_file_path() -> Option<PathBuf> {
    dsh_builtin::command_timing::get_timing_file_path()
}

/// Global shared timing instance for the shell
pub type SharedCommandTiming = Arc<RwLock<CommandTiming>>;

/// Create or load the shared timing instance
pub fn create_shared_timing() -> SharedCommandTiming {
    let timing = if let Some(path) = get_timing_file_path() {
        CommandTiming::open_storage(path)
    } else {
        CommandTiming::new()
    };
    Arc::new(RwLock::new(timing))
}

/// Format duration in human-readable form
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{}ms", ms)
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 3_600_000 {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1000;
        format!("{}m {}s", mins, secs)
    } else {
        let hours = ms / 3_600_000;
        let mins = (ms % 3_600_000) / 60_000;
        format!("{}h {}m", hours, mins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_stats_new() {
        let stats = CommandStats::new("git".to_string(), 100, true);
        assert_eq!(stats.command, "git");
        assert_eq!(stats.total_calls, 1);
        assert_eq!(stats.total_duration_ms, 100);
        assert_eq!(stats.failures, 0);
    }

    #[test]
    fn test_command_stats_record() {
        let mut stats = CommandStats::new("git".to_string(), 100, true);
        stats.record(200, false);

        assert_eq!(stats.total_calls, 2);
        assert_eq!(stats.total_duration_ms, 300);
        assert_eq!(stats.max_duration_ms, 200);
        assert_eq!(stats.min_duration_ms, 100);
        assert_eq!(stats.failures, 1);
    }

    #[test]
    fn test_average_duration() {
        let mut stats = CommandStats::new("git".to_string(), 100, true);
        stats.record(300, true);

        assert_eq!(stats.average_duration_ms(), 200);
    }

    #[test]
    fn test_success_rate() {
        let mut stats = CommandStats::new("git".to_string(), 100, true);
        stats.record(100, true);
        stats.record(100, false);
        stats.record(100, true);

        assert_eq!(stats.success_rate(), 75.0);
    }

    #[test]
    fn test_format_duration() {
        assert_eq!(format_duration(50), "50ms");
        assert_eq!(format_duration(1500), "1.5s");
        assert_eq!(format_duration(65000), "1m 5s");
        assert_eq!(format_duration(3_665_000), "1h 1m");
    }

    #[test]
    fn test_extract_command_name() {
        assert_eq!(extract_command_name("git status"), Some("git".to_string()));
        assert_eq!(
            extract_command_name("/usr/bin/ls -la"),
            Some("ls".to_string())
        );
        assert_eq!(
            extract_command_name("./script.sh"),
            Some("script.sh".to_string())
        );
        assert_eq!(
            extract_command_name("  cargo build  "),
            Some("cargo".to_string())
        );
        assert_eq!(extract_command_name(""), None);
        assert_eq!(extract_command_name("!help"), None);
        assert_eq!(extract_command_name("??generate"), None);
    }

    #[test]
    fn test_timing_record() {
        let mut timing = CommandTiming::new();
        timing.record("git", 0, StdDuration::from_millis(100));
        timing.record("git", 0, StdDuration::from_millis(200));
        timing.record("cargo", 1, StdDuration::from_millis(5000));

        assert_eq!(timing.stats.len(), 2);
        assert_eq!(timing.get("git").unwrap().total_calls, 2);
        assert_eq!(timing.get("cargo").unwrap().failures, 1);
        assert!(timing.is_dirty());
    }

    #[test]
    fn test_top_slowest() {
        let mut timing = CommandTiming::new();
        timing.record("fast", 0, StdDuration::from_millis(10));
        timing.record("slow", 0, StdDuration::from_millis(1000));
        timing.record("medium", 0, StdDuration::from_millis(100));

        let slowest = timing.top_slowest(2);
        assert_eq!(slowest.len(), 2);
        assert_eq!(slowest[0].command, "slow");
        assert_eq!(slowest[1].command, "medium");
    }

    #[test]
    fn test_top_frequent() {
        let mut timing = CommandTiming::new();
        timing.record("rare", 0, StdDuration::from_millis(100));
        timing.record("common", 0, StdDuration::from_millis(100));
        timing.record("common", 0, StdDuration::from_millis(100));
        timing.record("common", 0, StdDuration::from_millis(100));

        let frequent = timing.top_frequent(2);
        assert_eq!(frequent[0].command, "common");
        assert_eq!(frequent[0].total_calls, 3);
    }

    #[test]
    fn debounced_save_waits_until_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing.json");
        let mut timing = CommandTiming::new();

        timing.record("git", 0, StdDuration::from_millis(100));
        assert!(!timing.save_to_file_if_due(&path).unwrap());
        assert!(!path.exists());

        for _ in 1..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("git", 0, StdDuration::from_millis(100));
        }

        assert!(timing.save_to_file_if_due(&path).unwrap());
        assert!(path.exists());
        assert!(!timing.is_dirty());
    }

    #[test]
    fn background_ack_keeps_records_added_after_snapshot_dirty() {
        let mut timing = CommandTiming::new();
        for _ in 0..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("git", 0, StdDuration::from_millis(100));
        }
        let snapshot = timing.background_snapshot_if_due().unwrap();

        timing.record("cargo", 0, StdDuration::from_millis(200));
        timing.acknowledge_background_save(snapshot.generation(), snapshot.dirty_records());

        assert!(timing.is_dirty());
        assert_eq!(timing.dirty_records, 1);
        assert_eq!(timing.get("git").unwrap().total_calls, 10);
        assert_eq!(timing.get("cargo").unwrap().total_calls, 1);
    }

    #[test]
    fn background_ack_cleans_the_exact_saved_generation() {
        let mut timing = CommandTiming::new();
        for _ in 0..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("git", 0, StdDuration::from_millis(100));
        }
        let snapshot = timing.background_snapshot_if_due().unwrap();

        timing.acknowledge_background_save(snapshot.generation(), snapshot.dirty_records());

        assert!(!timing.is_dirty());
        assert_eq!(timing.dirty_records, 0);
    }

    #[test]
    fn timing_record_does_not_wrap_loaded_counters() {
        let mut stats = CommandStats::new("demo".into(), u64::MAX, false);
        stats.total_calls = u64::MAX;
        stats.failures = u64::MAX;
        stats.record(1, false);
        assert_eq!(stats.total_calls, u64::MAX);
        assert_eq!(stats.failures, u64::MAX);
        assert_eq!(stats.total_duration_ms, u64::MAX);
    }

    #[test]
    fn restoring_an_inaccessible_parent_does_not_enable_timing_saves() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("dogesh");
        let path = parent.join("timing.json");
        // A non-directory parent makes opening the file fail even as root.
        std::fs::write(&parent, b"blocked").unwrap();
        let mut timing = CommandTiming::open_storage(path.clone());
        std::fs::remove_file(&parent).unwrap();
        std::fs::create_dir(&parent).unwrap();
        let original = br#"{"stats":{},"collection_started":null}"#;
        std::fs::write(&path, original).unwrap();

        for _ in 0..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("echo", 0, StdDuration::ZERO);
        }
        assert!(timing.background_snapshot_if_due().is_none());
        assert!(timing.save_to_file(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    #[test]
    fn unreadable_timing_is_preserved_until_an_explicit_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing.json");
        std::fs::write(&path, b"broken").unwrap();
        let mut timing = CommandTiming::open_storage(path.clone());
        for _ in 0..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("before", 0, StdDuration::ZERO);
        }
        assert!(timing.background_snapshot_if_due().is_none());
        assert!(timing.save_to_file(&path).is_err());
        assert!(timing.force_save(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"broken");

        dsh_builtin::command_timing::CommandTiming::new()
            .save_to_file(&path)
            .unwrap();
        timing.reconcile_configured_storage();
        timing.record("after", 0, StdDuration::ZERO);
        timing.save_to_file(&path).unwrap();
        let saved = CommandTiming::load_from_file(&path).unwrap();
        assert!(saved.get("before").is_none());
        assert_eq!(saved.get("after").unwrap().total_calls, 1);
    }

    #[test]
    fn background_snapshot_cannot_overwrite_builtin_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("timing.json");
        let mut timing = CommandTiming::new_for_path(path.clone());
        for _ in 0..TIMING_SAVE_RECORD_THRESHOLD {
            timing.record("git", 0, StdDuration::from_millis(100));
        }
        let snapshot = timing.background_snapshot_if_due().unwrap();

        let cleared = dsh_builtin::command_timing::CommandTiming::new();
        cleared.save_to_file(&path).unwrap();

        assert_eq!(
            snapshot.write_to_file(&path).unwrap(),
            TimingWriteOutcome::SupersededByReset
        );
        assert!(
            dsh_builtin::command_timing::CommandTiming::load_from_file(&path)
                .unwrap()
                .stats
                .is_empty()
        );

        assert!(timing.background_snapshot_if_due().is_none());
        assert!(timing.stats.is_empty());
        assert!(!timing.is_dirty());
    }
}
