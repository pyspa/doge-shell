//! Publish startup database snapshots into the live history without replacing
//! foreground writes, navigation, or the loaded background persistence owner.
use super::*;

impl HistoryWrite {
    pub(super) fn into_message(self) -> (HistoryMsg, Arc<HistoryPersistAck>) {
        match self {
            Self::Batch {
                entries,
                context,
                persistence_id,
                commands,
            } => {
                let entries: Arc<[(String, i64)]> = entries.into();
                let ack = Arc::new(HistoryPersistAck {
                    persistence_id,
                    commands,
                    entries: Some(entries.clone()),
                    result: OnceLock::new(),
                });
                (
                    HistoryMsg::WriteBatch {
                        entries,
                        context,
                        ack: ack.clone(),
                    },
                    ack,
                )
            }
            Self::Outcome {
                command,
                context,
                metadata,
                persistence_id,
            } => {
                let ack = Arc::new(HistoryPersistAck {
                    persistence_id,
                    commands: vec![command.clone()],
                    entries: None,
                    result: OnceLock::new(),
                });
                (
                    HistoryMsg::RecordOutcome {
                        command,
                        context,
                        metadata,
                        ack: ack.clone(),
                    },
                    ack,
                )
            }
        }
    }
}

impl History {
    /// The loader has already read SQLite and started its canonical writer.
    /// Only in-memory merge work and channel sends happen under the live lock.
    pub(crate) fn install_startup_history(&mut self, loaded: History) {
        debug_assert!(self.db.is_none());
        self.db = loaded.db;
        self.sender = loaded.sender;
        self.writer_snapshot = loaded.writer_snapshot;
        self.failed_occurrences = loaded.failed_occurrences;
        self.pending_receipts = loaded.pending_receipts;
        self.merge_startup_baseline(loaded.histories);

        if self.sender.is_some() {
            let writes = self.startup_writes.take().unwrap_or_default();
            let mut writes = writes.into_iter();
            while let Some(write) = writes.next() {
                // Preserve failed handoff state; successful messages belong to
                // the writer and must never be replayed a second time.
                if self.send_to_writer(write.clone()).is_err() {
                    self.startup_writes = Some(std::iter::once(write).chain(writes).collect());
                    tracing::warn!("startup history writer disconnected during handoff");
                    break;
                }
            }
        }
    }

    /// A terminal failure has no persistence or retry owner. Keep the aggregate
    /// entries and pending snapshots, but release every original output payload
    /// and prevent later memory-only writes from growing an operation journal.
    pub(crate) fn end_startup_initialization(&mut self) {
        self.startup_writes = None;
    }

    /// The snapshot predates foreground writes. Existing entries contain the
    /// local delta, so add the database baseline exactly once, keeping the newest
    /// metadata. Merge the combined baseline once before any reload can apply.
    fn merge_startup_baseline(&mut self, entries: Vec<Entry>) {
        let selected = self
            .histories
            .get(self.current_index)
            .map(|entry| entry.entry.clone());
        let local = std::mem::take(&mut self.histories);
        self.histories = super::merge::merge_entries(
            entries,
            local
                .into_iter()
                .enumerate()
                .map(|(index, entry)| (index, entry, super::merge::CountMerge::Add)),
        );
        self.rebuild_normalized_entries();
        self.recent_cache = Self::recent_commands(&self.histories);
        self.current_index = selected
            .and_then(|command| {
                self.histories
                    .iter()
                    .position(|entry| entry.entry == command)
            })
            .unwrap_or(self.histories.len());
        for entry in &self.histories {
            if let Some(pending) = self.pending_persistence.get_mut(&entry.entry) {
                pending.entry = entry.clone();
            }
        }
        self.bump_revision();
    }
}
