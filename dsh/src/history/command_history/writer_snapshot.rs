//! Pair a WAL read snapshot with the local batches that it cannot yet contain.
use super::*;

#[derive(Debug, Clone)]
pub(super) struct WriterSnapshot {
    reader: Option<Db>,
    /// Only the commit and its acknowledgment run under this lock. SQLite can
    /// wait for a different session's write lock before reaching that point.
    pub(super) commit: Arc<ParkingMutex<()>>,
}

impl WriterSnapshot {
    pub(super) fn new(db: &Db) -> Self {
        Self {
            reader: db.open_reader().ok(),
            commit: Arc::default(),
        }
    }

    pub(super) fn reader(&self, db: &Db) -> Result<Db> {
        // Retry opening on demand if the initial connection was unavailable.
        self.reader.clone().map_or_else(|| db.open_reader(), Ok)
    }
}

pub(super) fn add_occurrences(
    missing: &mut HashMap<String, FailedOccurrences>,
    id: u64,
    entries: &[(String, i64)],
) {
    for (position, (command, when)) in entries.iter().enumerate() {
        let occurrence = (*when, id, position);
        let entry = missing.entry(command.clone()).or_insert(FailedOccurrences {
            count: 0,
            latest: occurrence,
        });
        entry.count += 1;
        entry.latest = entry.latest.max(occurrence);
    }
}
