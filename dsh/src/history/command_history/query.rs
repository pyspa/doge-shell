//! Read-only queries over `History`: prefix search, the `HistoryQuery`/`EntryMatcher`-driven `search_entries`, event log reads for `shell_history`, and the test-only entry injector.
use super::*;
use anyhow::Context as _;
use rusqlite::OptionalExtension;

/// Narrow the ordered disk scan only. Pending updates still need their
/// unfiltered baselines, and EntryMatcher remains authoritative after merge.
fn disk_filters(
    query: &HistoryQuery,
    stamp: &str,
    has: impl Fn(&str) -> bool,
    params: &mut Vec<rusqlite::types::Value>,
) -> String {
    let mut sql = String::new();
    if let Some(range) = &query.time_range {
        sql.push_str(&format!(" AND {stamp} BETWEEN ? AND ?"));
        params.extend([(*range.start()).into(), (*range.end()).into()]);
    }
    if has("exit_code") {
        if let Some(code) = query.exit_code {
            sql.push_str(" AND exit_code = ?");
            params.push(code.into());
        }
        sql.push_str(match query.status {
            HistoryStatusFilter::Any => "",
            HistoryStatusFilter::Success => " AND exit_code = 0",
            HistoryStatusFilter::Failure => " AND exit_code <> 0",
        });
    }
    if let Some(ms) = query.min_duration_ms.filter(|ms| *ms > 0)
        && let Ok(ms) = i64::try_from(ms)
        && has("duration_ms")
    {
        sql.push_str(" AND duration_ms >= ?");
        params.push(ms.into());
    }
    let scope = match query.scope {
        HistoryScope::Cwd => Some(("cwd", &query.current_cwd)),
        HistoryScope::Session => Some(("session_id", &query.current_session_id)),
        _ => None,
    };
    if let Some((column, target)) = scope
        && has(column)
    {
        sql.push_str(&format!(" AND {column} IS ?"));
        params.push(target.clone().into());
    }
    sql
}

impl History {
    pub fn command_events(&self, author: Option<&str>, limit: usize) -> Result<Vec<CommandEvent>> {
        self.command_events_filtered(author, limit, false)
    }

    pub fn command_events_filtered(
        &self,
        author: Option<&str>,
        limit: usize,
        failures_only: bool,
    ) -> Result<Vec<CommandEvent>> {
        self.search_command_events(
            author,
            &HistoryQuery {
                status: if failures_only {
                    HistoryStatusFilter::Failure
                } else {
                    HistoryStatusFilter::Any
                },
                limit: Some(limit),
                ..Default::default()
            },
        )
    }

    /// Read ledger events newest first, applying every condition before the limit.
    /// Project context is inferred from the current filesystem, since the ledger
    /// stores cwd but no historical project marker. Cache each distinct cwd.
    pub fn search_command_events(
        &self,
        author: Option<&str>,
        query: &HistoryQuery,
    ) -> Result<Vec<CommandEvent>> {
        if query.limit == Some(0) {
            return Ok(Vec::new());
        }
        let db = match (&self.db, &self.writer_snapshot) {
            (Some(db), Some(writer)) => Some(writer.reader(db)?),
            (Some(db), None) => Some(db.clone()),
            (None, _) if self.startup_writes.is_some() => Self::open_saved()?.db,
            (None, _) => None,
        };
        let Some(db) = db else {
            return Ok(Vec::new());
        };
        let conn = db.get_connection();
        let mut has_disposition = true;
        if conn.is_readonly("main")? {
            // The execution ledger may be missing entirely in older files.
            let has_ledger = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'command_events')",
                [],
                |row| row.get::<_, bool>(0),
            )?;
            if !has_ledger {
                return Ok(Vec::new());
            }
            has_disposition = conn.column_exists(None, "command_events", "is_command")?;
        }
        let author = author.filter(|author| *author != "all");
        let author_filter = if author.is_some() {
            "author = ?1 AND "
        } else {
            ""
        };
        let filter = history_command_filter(has_disposition);
        let mut params: Vec<rusqlite::types::Value> =
            author.map(|s| s.to_owned().into()).into_iter().collect();
        let extra = disk_filters(query, "started_at", |_| true, &mut params);
        let mut stmt = conn.prepare(&format!(
            "SELECT id, command, cwd, started_at, duration_ms, exit_code, session_id, hostname, author, output
             FROM command_events WHERE {author_filter}{filter}{extra} ORDER BY started_at DESC, id DESC"
        ))?;
        let map_row = |row: &rusqlite::Row<'_>| {
            Ok(CommandEvent {
                id: row.get(0)?,
                command: row.get(1)?,
                cwd: row.get(2)?,
                started_at: row.get(3)?,
                duration_ms: row
                    .get::<_, Option<i64>>(4)?
                    .map(|value| value.max(0) as u64),
                exit_code: row.get(5)?,
                session_id: row.get(6)?,
                hostname: row.get(7)?,
                author: row.get(8)?,
                output: row.get(9)?,
            })
        };
        let rows = stmt.query_map(rusqlite::params_from_iter(params), map_row)?;
        let matcher = EntryMatcher::new(query);
        let mut projects = HashMap::new();
        let mut matched = Vec::new();
        // Stream rather than materializing the ledger: memory for event results
        // is bounded by the requested limit, even when older events must be read.
        for row in rows {
            let event = row?;
            let project = if query.scope == HistoryScope::Project {
                event.cwd.as_deref().and_then(|cwd| {
                    projects
                        .entry(cwd.to_owned())
                        .or_insert_with(|| {
                            super::super::context::get_current_context_from(std::path::Path::new(
                                cwd,
                            ))
                        })
                        .as_deref()
                })
            } else {
                None
            };
            if !matcher.matches_event(&event, project) {
                continue;
            }
            matched.push(event);
            if query.limit.is_some_and(|limit| matched.len() >= limit) {
                break;
            }
        }
        Ok(matched)
    }

    pub fn record_external_event(&mut self, event: CommandEvent) -> Result<()> {
        let db = self
            .db
            .as_mut()
            .context("persistent history is unavailable")?;
        let metadata = HistoryMetadata {
            exit_code: event.exit_code,
            duration_ms: event.duration_ms,
            cwd: event.cwd,
            session_id: event.session_id,
            hostname: event.hostname,
            started_at: event.started_at,
            author: event.author,
            output: event.output,
            ledger_mode: CommandLedgerMode::Output,
        };
        // An external event identifies its own execution, not the local aggregate row.
        Self::append_event_sync(db, &event.command, &metadata)
    }

    /// Search for the first entry matching the given prefix.
    pub fn search_first(&self, word: &str) -> Option<&str> {
        self.commands_by_recency()
            .find(|entry| entry.starts_with(word))
    }

    /// Inline suggestions must add text, even if the newest match is exact.
    pub(crate) fn first_extension(&self, input: &str) -> Option<&str> {
        self.commands_by_recency()
            .find(|entry| entry.len() > input.len() && entry.starts_with(input))
    }

    fn commands_by_recency(&self) -> impl Iterator<Item = &str> {
        self.recent_cache
            .iter()
            .rev()
            .map(String::as_str)
            .chain(self.histories.iter().rev().map(|hist| hist.entry.as_str()))
    }

    /// Get recent commands for context.
    pub fn get_recent_context(&self, limit: usize) -> Vec<String> {
        self.histories
            .iter()
            .rev()
            .take(limit)
            .map(|e| e.entry.clone())
            .collect()
    }

    /// Explicit history searches include the archive and the session's unpersisted edits.
    pub(crate) fn search_all_entries(&mut self, query: &HistoryQuery) -> Result<Vec<Entry>> {
        if query.limit == Some(0) {
            return Ok(Vec::new());
        }
        let Some(db) = self.db.clone() else {
            if self.startup_writes.is_some()
                && let Some(db) = Self::open_saved()?.db
            {
                return self.search_during_startup(&db, query);
            }
            return Ok(self.search_entries(query));
        };

        let (reader, commit) = if let Some(writer) = &self.writer_snapshot {
            (writer.reader(&db)?, Some(writer.commit.clone()))
        } else {
            (db, None)
        };
        let conn = reader.get_connection();
        let snapshot = conn.unchecked_transaction()?;
        {
            let _boundary = commit.as_ref().map(|gate| gate.lock());
            self.drain_persistence_acks();
            // BEGIN DEFERRED alone does not pin a WAL snapshot. Once this read
            // succeeds, later commits cannot also appear in the pending delta.
            snapshot.query_row(
                "SELECT rootpage FROM sqlite_schema WHERE name = 'command_history'",
                [],
                |_| Ok(()),
            )?;
        }
        let mut missing = self.failed_occurrences.clone();
        for ack in &self.pending_receipts {
            if let Some(entries) = &ack.entries {
                writer_snapshot::add_occurrences(&mut missing, ack.persistence_id, entries);
            }
        }
        let updates = self
            .pending_entries_snapshot()
            .into_iter()
            .enumerate()
            .map(|(i, pending)| pending.into_update(i, &missing))
            .collect();
        Self::search_archive(&snapshot, query, updates)
    }

    pub(super) fn search_during_startup(
        &self,
        db: &Db,
        query: &HistoryQuery,
    ) -> Result<Vec<Entry>> {
        // The loader creates the file before publishing its first table.
        let conn = db.get_connection();
        let snapshot = conn.unchecked_transaction()?;
        let ready = snapshot.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'command_history')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !ready {
            return Ok(self.search_entries(query));
        }

        // The publisher needs the live lock before it can enqueue these deltas.
        let updates = self
            .histories
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, entry)| (i, entry, super::merge::CountMerge::Add))
            .collect();
        Self::search_archive(&snapshot, query, updates)
    }

    fn search_archive(
        snapshot: &rusqlite::Transaction<'_>,
        query: &HistoryQuery,
        updates: Vec<(usize, Entry, super::merge::CountMerge)>,
    ) -> Result<Vec<Entry>> {
        let schema = snapshot.prepare("SELECT * FROM command_history LIMIT 0")?;
        let columns: Vec<_> = schema.column_names().collect();
        let optional_fields = [
            ("count", "1"),
            ("context", "NULL"),
            ("exit_code", "NULL"),
            ("duration_ms", "NULL"),
            ("cwd", "NULL"),
            ("session_id", "NULL"),
            ("hostname", "NULL"),
        ]
        .map(|(column, fallback)| {
            if columns.contains(&column) {
                column
            } else {
                fallback
            }
        })
        .join(", ");
        let filter = history_command_filter(columns.contains(&"is_command"));
        let select =
            format!("SELECT command, timestamp, {optional_fields}, id FROM command_history");
        let decode = |row: &rusqlite::Row<'_>| {
            Ok((
                row.get::<_, i64>(9)?,
                super::reload::decode_entry::<true>(row)?,
            ))
        };
        let mut stored = Vec::new();
        let mut baseline_ids = std::collections::HashSet::new();
        if !updates.is_empty() {
            // Resolve each local change through the command index. A new command
            // has no baseline and should not force a full scan for a limited query.
            let mut lookup =
                snapshot.prepare(&format!("{select} WHERE command = ?1 AND {filter}"))?;
            for (_, entry, _) in &updates {
                if let Some((id, baseline)) = lookup.query_row([&entry.entry], decode).optional()? {
                    baseline_ids.insert(id);
                    stored.push((id, baseline));
                }
            }
        }
        let mut params = Vec::new();
        let extra = disk_filters(
            query,
            "timestamp",
            |name| columns.contains(&name),
            &mut params,
        );
        let mut recent = snapshot.prepare(&format!(
            "{select} WHERE {filter}{extra} ORDER BY timestamp DESC, id DESC"
        ))?;
        let mut rows = recent.query(rusqlite::params_from_iter(params))?;
        let matcher = EntryMatcher::new(query);
        let limit = query.limit.unwrap_or(usize::MAX);
        let mut matches = 0;
        while let Some(row) = rows.next()? {
            // Reject misses before allocating the entry and all its metadata.
            let normalized = if let Some(needle) = &matcher.normalized_text {
                let command = row.get_ref(0)?.as_str()?.to_lowercase();
                if !command.contains(needle.as_str()) {
                    continue;
                }
                Some(command)
            } else {
                None
            };
            let (id, entry) = decode(row)?;
            if !baseline_ids.contains(&id) && matcher.matches(&entry, normalized.as_deref()) {
                stored.push((id, entry));
                matches += 1;
                if matches == limit {
                    break;
                }
            }
        }
        if updates.is_empty() {
            return Ok(stored.into_iter().map(|(_, entry)| entry).collect());
        }
        stored.sort_unstable_by_key(|(id, entry)| (entry.when, *id));
        let stored = stored.into_iter().map(|(_, entry)| entry).collect();
        Ok(super::merge::merge_entries(stored, updates.into_iter())
            .into_iter()
            .rev()
            .filter(|entry| matcher.matches(entry, None))
            .take(limit)
            .collect())
    }

    pub fn search_entries(&self, query: &HistoryQuery) -> Vec<Entry> {
        if query.limit == Some(0) {
            return Vec::new();
        }

        let matcher = EntryMatcher::new(query);
        let cache_usable = self.normalized_entries.len() == self.histories.len();
        let mut matched = Vec::new();

        for (index, entry) in self.histories.iter().enumerate().rev() {
            let normalized_entry = cache_usable.then(|| self.normalized_entries[index].as_str());
            if !matcher.matches(entry, normalized_entry) {
                continue;
            }

            matched.push(entry.clone());
            if let Some(limit) = query.limit
                && matched.len() >= limit
            {
                break;
            }
        }

        matched
    }

    /// The most recent `max` entries, newest first, as an owned snapshot.
    ///
    /// Lets an interactive picker re-filter on every keystroke without holding
    /// the history lock for the duration of the session.
    pub fn snapshot_entries(&self, max: usize) -> Vec<Entry> {
        self.histories.iter().rev().take(max).cloned().collect()
    }

    /// Get an iterator over history entries.
    pub fn iter(&self) -> std::slice::Iter<'_, Entry> {
        self.histories.iter()
    }

    /// Add a test entry (for testing only).
    #[cfg(test)]
    pub fn add_test_entry(&mut self, entry: &str) {
        self.histories.push(Entry {
            entry: entry.to_string(),
            when: Local::now().timestamp(),
            count: 1,
            context: None,
            exit_code: None,
            duration_ms: None,
            cwd: None,
            session_id: None,
            hostname: None,
        });
        self.normalized_entries
            .push(Self::normalized_command(entry));
        self.size = self.histories.len();
        self.current_index = self.histories.len();
        self.bump_revision();
    }
}
