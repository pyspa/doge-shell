//! Output history management for command output capture
//!
//! Provides a ring buffer to store recent command outputs,
//! accessible via $OUT[N] and $ERR[N] variables.

use std::collections::VecDeque;
use std::time::SystemTime;

/// Default maximum number of output entries to keep
const DEFAULT_MAX_ENTRIES: usize = 100;

/// Default maximum size per entry (1MB)
const DEFAULT_MAX_SIZE_PER_ENTRY: usize = 1024 * 1024;

/// Default maximum total size (50MB)
const DEFAULT_MAX_TOTAL_SIZE: usize = 50 * 1024 * 1024;

/// A single output history entry
#[derive(Debug, Clone)]
pub struct OutputEntry {
    /// Monotonic session-local identifier for internal references
    pub id: u64,
    /// The command that was executed
    pub command: String,
    /// Standard output from the command
    pub stdout: String,
    /// Standard error from the command
    pub stderr: String,
    /// Exit code of the command
    pub exit_code: i32,
    /// Timestamp when the command was executed
    pub timestamp: SystemTime,
}

impl OutputEntry {
    /// Create a new output entry
    pub fn new(command: String, stdout: String, stderr: String, exit_code: i32) -> Self {
        Self {
            id: 0,
            command,
            stdout,
            stderr,
            exit_code,
            timestamp: SystemTime::now(),
        }
    }

    /// Get the total size of this entry in bytes
    pub fn size(&self) -> usize {
        self.command.len() + self.stdout.len() + self.stderr.len()
    }

    /// Truncate the output if it exceeds the given size
    pub fn truncate(&mut self, max_size: usize) {
        truncate_outputs(&mut self.stdout, &mut self.stderr, max_size);
    }
}

pub(crate) fn truncate_outputs(stdout: &mut String, stderr: &mut String, max_size: usize) {
    let total = stdout.len() + stderr.len();
    if total <= max_size {
        return;
    }

    let stdout_budget = (max_size as u128 * stdout.len() as u128 / total as u128) as usize;
    let stdout_max = stdout.floor_char_boundary(stdout_budget);
    let stderr_max = stderr.floor_char_boundary(max_size - stdout_max);

    if stdout.len() > stdout_max {
        stdout.truncate(stdout_max);
        stdout.push_str("\n... (truncated)");
        stdout.shrink_to_fit();
    }
    if stderr.len() > stderr_max {
        stderr.truncate(stderr_max);
        stderr.push_str("\n... (truncated)");
        stderr.shrink_to_fit();
    }
}

/// Ring buffer for storing command output history
#[derive(Debug)]
pub struct OutputHistory {
    /// The stored entries (most recent first)
    entries: VecDeque<OutputEntry>,
    /// Maximum number of entries to keep
    max_entries: usize,
    /// Maximum size per entry
    max_size_per_entry: usize,
    /// Current total size of all entries
    total_size: usize,
    /// Maximum total size
    max_total_size: usize,
    /// Next monotonic id to assign to pushed entries
    next_id: u64,
}

impl Default for OutputHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputHistory {
    /// Create a new output history with default settings
    pub fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(DEFAULT_MAX_ENTRIES),
            max_entries: DEFAULT_MAX_ENTRIES,
            max_size_per_entry: DEFAULT_MAX_SIZE_PER_ENTRY,
            total_size: 0,
            max_total_size: DEFAULT_MAX_TOTAL_SIZE,
            next_id: 1,
        }
    }

    /// Create a new output history with custom settings
    pub fn with_capacity(
        max_entries: usize,
        max_size_per_entry: usize,
        max_total_size: usize,
    ) -> Self {
        Self {
            entries: VecDeque::with_capacity(max_entries),
            max_entries,
            max_size_per_entry,
            total_size: 0,
            max_total_size,
            next_id: 1,
        }
    }

    /// Push a new entry to the history
    ///
    /// The entry is added to the front (index 1 = most recent)
    /// Older entries are evicted if necessary to maintain size limits. Entries
    /// that cannot fit even on their own are discarded without evicting history.
    pub fn push(&mut self, mut entry: OutputEntry) {
        if self.max_entries == 0 {
            return;
        }
        // Truncate entry if it exceeds per-entry limit
        entry.truncate(self.max_size_per_entry);
        let entry_size = entry.size();

        if entry_size > self.max_total_size {
            return;
        }

        if entry.id == 0 {
            entry.id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
        } else {
            self.next_id = self.next_id.max(entry.id.saturating_add(1));
        }

        // Remove old entries if we exceed max entries
        while self.entries.len() >= self.max_entries {
            if let Some(old) = self.entries.pop_back() {
                self.total_size = self.total_size.saturating_sub(old.size());
            }
        }

        // Remove old entries if we exceed total size limit
        while self.total_size > self.max_total_size - entry_size && !self.entries.is_empty() {
            if let Some(old) = self.entries.pop_back() {
                self.total_size = self.total_size.saturating_sub(old.size());
            }
        }

        // Add the new entry to the front
        self.total_size += entry_size;
        self.entries.push_front(entry);
    }

    /// Get an entry by index (1-based, 1 = most recent)
    pub fn get(&self, index: usize) -> Option<&OutputEntry> {
        if index == 0 || index > self.entries.len() {
            None
        } else {
            self.entries.get(index - 1)
        }
    }

    /// Get stdout by index (1-based, 1 = most recent)
    pub fn get_stdout(&self, index: usize) -> Option<&str> {
        self.get(index).map(|e| e.stdout.as_str())
    }

    /// Get stderr by index (1-based, 1 = most recent)
    pub fn get_stderr(&self, index: usize) -> Option<&str> {
        self.get(index).map(|e| e.stderr.as_str())
    }

    /// Get the most recent stdout
    pub fn last_stdout(&self) -> Option<&str> {
        self.get_stdout(1)
    }

    /// Get the most recent stderr
    pub fn last_stderr(&self) -> Option<&str> {
        self.get_stderr(1)
    }

    /// Get the number of entries
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Check if the history is empty
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clear all entries
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_size = 0;
    }

    /// Get an iterator over all entries (most recent first)
    pub fn iter(&self) -> impl Iterator<Item = &OutputEntry> {
        self.entries.iter()
    }

    /// Get the current total size
    pub fn total_size(&self) -> usize {
        self.total_size
    }
    /// Get all entries as a vector (recent first)
    pub fn get_all_entries(&self) -> Vec<OutputEntry> {
        self.entries.iter().cloned().collect()
    }

    /// Latest assigned output id, or 0 when no output has been captured.
    pub fn latest_id(&self) -> u64 {
        self.next_id.saturating_sub(1)
    }

    /// Return entries with ids greater than the supplied id, oldest first.
    pub fn entries_after_id(&self, id: u64) -> Vec<OutputEntry> {
        let mut entries: Vec<_> = self
            .entries
            .iter()
            .filter(|entry| entry.id > id)
            .cloned()
            .collect();
        entries.sort_by_key(|entry| entry.id);
        entries
    }
}

/// Parse an output variable name like "$OUT[N]" or "OUT[N]"
///
/// Returns the index if the variable matches the pattern
pub fn parse_output_var(key: &str, prefix: &str) -> Option<usize> {
    let key = key.strip_prefix('$').unwrap_or(key);

    // Check for simple form: "OUT" or "ERR" (index 1)
    if key == prefix {
        return Some(1);
    }

    // Check for indexed form: "OUT[N]" or "ERR[N]"
    let pattern = format!("{}[", prefix);
    if key.starts_with(&pattern) && key.ends_with(']') {
        let inner = &key[pattern.len()..key.len() - 1];
        return inner.parse().ok();
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_output_entry_new() {
        let entry = OutputEntry::new(
            "ls".to_string(),
            "file1\nfile2".to_string(),
            "".to_string(),
            0,
        );
        assert_eq!(entry.command, "ls");
        assert_eq!(entry.stdout, "file1\nfile2");
        assert_eq!(entry.exit_code, 0);
    }

    #[test]
    fn test_output_entry_size() {
        let entry = OutputEntry::new(
            "cmd".to_string(), // 3 bytes
            "out".to_string(), // 3 bytes
            "err".to_string(), // 3 bytes
            0,
        );
        assert_eq!(entry.size(), 9);
    }

    #[test]
    fn test_output_entry_truncate() {
        let mut entry = OutputEntry::new("cmd".to_string(), "a".repeat(100), "b".repeat(100), 0);
        entry.truncate(50);
        assert!(entry.stdout.len() + entry.stderr.len() <= 100); // some overhead for truncation message
    }

    #[test]
    fn truncation_releases_large_output_buffers() {
        let mut entry = OutputEntry::new("cmd".into(), "a".repeat(65536), "b".repeat(65536), 0);
        entry.truncate(128);
        for stream in [&entry.stdout, &entry.stderr] {
            assert!(stream.ends_with("... (truncated)"));
            assert!(stream.capacity() < 65536);
        }
    }

    #[test]
    fn test_output_history_push_and_get() {
        let mut history = OutputHistory::new();

        history.push(OutputEntry::new("cmd1".into(), "out1".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd2".into(), "out2".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd3".into(), "out3".into(), "".into(), 0));

        assert_eq!(history.len(), 3);
        assert_eq!(history.get(1).map(|entry| entry.id), Some(3));
        assert_eq!(history.get_stdout(1), Some("out3")); // Most recent
        assert_eq!(history.get_stdout(2), Some("out2"));
        assert_eq!(history.get_stdout(3), Some("out1")); // Oldest
        assert_eq!(history.get_stdout(4), None); // Out of bounds
    }

    #[test]
    fn test_output_history_max_entries() {
        let mut history = OutputHistory::with_capacity(3, 1024, 1024 * 1024);

        history.push(OutputEntry::new("cmd1".into(), "out1".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd2".into(), "out2".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd3".into(), "out3".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd4".into(), "out4".into(), "".into(), 0));

        assert_eq!(history.len(), 3);
        assert_eq!(history.get_stdout(1), Some("out4")); // Most recent
        assert_eq!(history.get_stdout(3), Some("out2")); // Oldest (cmd1 was evicted)
    }

    #[test]
    fn zero_capacity_discards_output() {
        let mut history = OutputHistory::with_capacity(0, 1024, 1024);
        history.push(OutputEntry::new("cmd".into(), "out".into(), "".into(), 0));
        assert!(history.is_empty());
        assert_eq!(history.total_size(), 0);
        assert_eq!(history.latest_id(), 0);
    }

    #[test]
    fn oversized_entry_preserves_retained_output() {
        let mut history = OutputHistory::with_capacity(1, 1024, 6);
        history.push(OutputEntry::new("one".into(), "out".into(), "".into(), 0));
        history.push(OutputEntry::new("toolong".into(), "".into(), "".into(), 0));
        assert_eq!(history.last_stdout(), Some("out"));
        assert_eq!(history.total_size(), 6);
        assert_eq!(history.latest_id(), 1);
        history.push(OutputEntry::new("two".into(), "new".into(), "".into(), 0));
        assert_eq!(history.last_stdout(), Some("new"));
        assert_eq!(history.latest_id(), 2);
    }

    #[test]
    fn test_output_history_clear() {
        let mut history = OutputHistory::new();
        history.push(OutputEntry::new("cmd1".into(), "out1".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd2".into(), "out2".into(), "".into(), 0));

        history.clear();

        assert!(history.is_empty());
        assert_eq!(history.total_size(), 0);
        assert_eq!(history.latest_id(), 2);
    }

    #[test]
    fn test_entries_after_id_are_oldest_first() {
        let mut history = OutputHistory::new();

        history.push(OutputEntry::new("cmd1".into(), "out1".into(), "".into(), 0));
        let first_id = history.latest_id();
        history.push(OutputEntry::new("cmd2".into(), "out2".into(), "".into(), 0));
        history.push(OutputEntry::new("cmd3".into(), "out3".into(), "".into(), 0));

        let entries = history.entries_after_id(first_id);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.command.as_str())
                .collect::<Vec<_>>(),
            vec!["cmd2", "cmd3"]
        );
    }

    #[test]
    fn test_parse_output_var() {
        // Simple form
        assert_eq!(parse_output_var("OUT", "OUT"), Some(1));
        assert_eq!(parse_output_var("$OUT", "OUT"), Some(1));
        assert_eq!(parse_output_var("ERR", "ERR"), Some(1));
        assert_eq!(parse_output_var("$ERR", "ERR"), Some(1));

        // Indexed form
        assert_eq!(parse_output_var("OUT[1]", "OUT"), Some(1));
        assert_eq!(parse_output_var("$OUT[1]", "OUT"), Some(1));
        assert_eq!(parse_output_var("OUT[5]", "OUT"), Some(5));
        assert_eq!(parse_output_var("ERR[3]", "ERR"), Some(3));

        // Invalid
        assert_eq!(parse_output_var("OUT[abc]", "OUT"), None);
        assert_eq!(parse_output_var("FOO", "OUT"), None);
        assert_eq!(parse_output_var("OUT[", "OUT"), None);
    }

    #[test]
    fn test_output_history_last_stdout() {
        let mut history = OutputHistory::new();
        assert_eq!(history.last_stdout(), None);

        history.push(OutputEntry::new(
            "cmd1".into(),
            "out1".into(),
            "err1".into(),
            0,
        ));
        assert_eq!(history.last_stdout(), Some("out1"));
        assert_eq!(history.last_stderr(), Some("err1"));
    }

    #[test]
    fn test_truncate_multibyte_panic() {
        // "あ" is 3 bytes.
        // repeating it 10 times makes 30 bytes.
        let s = "あ".repeat(10);
        let mut entry = OutputEntry::new("cmd".into(), s.clone(), s.clone(), 0);

        // Truncate to 10 bytes.
        // 10 is not a multiple of 3, so it lands inside a character.
        // This should NOT panic, but currently does.
        entry.truncate(10);

        // We verify that we didn't panic and the size is respected
        assert!(entry.stdout.len() <= 10 + 20); // +20 for potential "... (truncated)" overhead
        assert!(entry.stderr.len() <= 10 + 20);
    }
}
