//! Frecency-based history management.
//!
//! Provides directory history with frecency scoring (frequency + recency)
//! and context-aware boosting.

use super::context::get_current_context;
use crate::db::Db;
use crate::environment;
use anyhow::Result;
mod persistence;
use dsh_frecency::{FrecencyStore, ItemStats, SortMethod};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use persistence::{DirectoryChange, DirectoryVisit, PendingChanges, flush_changes, read_snapshot};
use std::fmt;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};
use std::thread;

/// Message types for background frecency writer.
enum FrecencyMsg {
    Save,
    Reload {
        base_revision: u64,
        half_life: f32,
        complete: FrecencyReloadCallback,
    },
}

type FrecencyReloadCallback = Box<dyn FnOnce(Result<FrecencyReloadSnapshot>) + Send + 'static>;

pub(crate) struct FrecencyReloadSnapshot {
    base_revision: u64,
    store: Arc<FrecencyStore>,
}

impl fmt::Debug for FrecencyReloadSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrecencyReloadSnapshot")
            .field("base_revision", &self.base_revision)
            .field("entries", &self.store.items.len())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrecencyReloadApply {
    Applied,
    Stale,
}

/// Frecency-based history for directory navigation.
pub struct FrecencyHistory {
    pub(crate) db: Option<Db>,
    pub store: Option<Arc<FrecencyStore>>,
    // Script sessions keep recording visits while the saved rows are still
    // on disk. A read can populate this through &self; the next mutation
    // moves the result into the ordinary store.
    deferred: Option<OnceLock<FrecencyStore>>,
    // The session epoch still applies to undated rows after the first query.
    script_epoch: Option<f64>,
    histories: Option<Vec<ItemStats>>,
    current_index: usize,
    pub search_word: Option<String>,
    prev_search_word: String,
    matcher: SkimMatcherV2,
    sender: Option<Sender<FrecencyMsg>>,
    pending: PendingChanges,
    startup_visits: Option<Vec<DirectoryVisit>>,
    revision: u64,
}

impl fmt::Debug for FrecencyHistory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrecencyHistory")
            .field("db", &self.db)
            .field("store", &self.store.as_ref().map(|_| "FrecencyStore"))
            .field("current_index", &self.current_index)
            .field("search_word", &self.search_word)
            .finish()
    }
}

impl Default for FrecencyHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl FrecencyHistory {
    /// Create a new empty frecency history.
    pub fn new() -> Self {
        let matcher = SkimMatcherV2::default();
        FrecencyHistory {
            db: None,
            deferred: None,
            script_epoch: None,
            store: Some(Arc::new(FrecencyStore::default())),
            histories: None,
            current_index: 0,
            search_word: None,
            prev_search_word: "".to_string(),
            matcher,
            sender: None,
            pending: PendingChanges::default(),
            startup_visits: None,
            revision: 0,
        }
    }

    pub(crate) fn new_for_startup() -> Self {
        Self {
            startup_visits: Some(Vec::new()),
            ..Self::new()
        }
    }

    /// The loader has already read the snapshot and started its writer.
    pub(crate) fn install_startup_history(&mut self, mut loaded: Self) {
        for visit in self.startup_visits.take().unwrap_or_default() {
            loaded.record_visit(visit);
        }
        loaded.save_background();
        *self = loaded;
    }

    pub(crate) fn end_startup_initialization(&mut self) {
        // Keep the live store for this session after a failed database open.
        self.startup_visits = None;
    }

    /// Create a frecency history from a database file.
    pub fn from_file(name: &str) -> Result<Self> {
        let file_path = environment::get_data_file(format!("{}.db", name).as_str())?;
        Self::from_db(Db::new(file_path)?)
    }

    pub(crate) fn for_script(name: &str) -> Result<Self> {
        let file_path = environment::get_data_file(format!("{name}.db").as_str())?;
        Ok(Self::deferred_from_db(Db::new(file_path)?))
    }

    fn deferred_from_db(db: Db) -> Self {
        Self::script_at(db, dsh_frecency::current_time_secs())
    }

    fn script_at(db: Db, start: f64) -> Self {
        Self {
            db: Some(db),
            deferred: Some(OnceLock::new()),
            script_epoch: Some(start),
            store: Some(Arc::new(FrecencyStore {
                reference_time: start,
                ..Default::default()
            })),
            ..Self::new()
        }
    }

    /// Create a frecency history backed by an open database.
    pub(crate) fn from_db(db: Db) -> Result<Self> {
        let store = read_snapshot(&db.get_connection(), FrecencyStore::default(), None)
            .unwrap_or_else(|err| {
                tracing::warn!("frecency: failed to load directory snapshot: {err}");
                FrecencyStore::default()
            });
        Ok(Self {
            db: Some(db),
            store: Some(Arc::new(store)),
            ..Self::new()
        })
    }

    fn snapshot(&self) -> Result<Option<&FrecencyStore>> {
        let (Some(cache), Some(db), Some(session)) = (&self.deferred, &self.db, &self.store) else {
            return Ok(self.store.as_deref());
        };
        if cache.get().is_none() {
            // Same lock order as flush_changes. A visit is either committed
            // or queued (including a failed batch), never both or in flight.
            let conn = db.get_connection();
            // Legacy rows have no absolute access time. Their fallback must
            // precede visits made since startup, even on a much later query.
            let mut store = read_snapshot(
                &conn,
                FrecencyStore {
                    half_life: session.half_life,
                    ..Default::default()
                },
                self.script_epoch,
            )?;
            for change in self.pending.lock().iter() {
                // Deletes require prune(), which materializes the store first.
                if let DirectoryChange::Visit(visit) = change {
                    store.add_at(&visit.path, visit.context.clone(), visit.at);
                }
            }
            store.size = store.items.len();
            let _ = cache.set(store);
        }
        Ok(cache.get())
    }

    fn query_store(&self) -> Option<&FrecencyStore> {
        self.snapshot().unwrap_or_else(|err| {
            tracing::warn!("frecency: failed to load directory snapshot: {err}");
            self.store.as_deref()
        })
    }

    fn promote_snapshot(&mut self) {
        if let Some(store) = self.deferred.as_mut().and_then(OnceLock::take) {
            self.store = Some(Arc::new(store));
            self.deferred = None;
        }
    }

    /// Start the background writer thread.
    pub fn start_background_writer(&mut self) {
        if let Some(db) = &self.db {
            let db_clone = db.clone();
            let pending = self.pending.clone();
            let epoch = self.script_epoch;
            let (tx, rx) = mpsc::channel();
            self.sender = Some(tx);

            thread::spawn(move || {
                let db = db_clone;
                while let Ok(msg) = rx.recv() {
                    match msg {
                        FrecencyMsg::Save => {
                            if let Err(err) = flush_changes(&db, &pending) {
                                tracing::warn!("frecency: saving visits failed: {err}");
                            }
                        }
                        FrecencyMsg::Reload {
                            base_revision,
                            half_life,
                            complete,
                        } => {
                            complete(flush_changes(&db, &pending).and_then(|()| {
                                Self::load_reload_snapshot(&db, base_revision, half_life, epoch)
                            }));
                        }
                    }
                }
            });
        }
    }

    /// Set the search word for filtering.
    pub fn set_search_word(&mut self, word: String) {
        if let Some(ref prev) = self.search_word {
            self.prev_search_word = prev.clone();
        }
        if word.is_empty() {
            self.search_word = None;
        } else {
            self.search_word = Some(word);
        }
    }

    // Indexed accessor kept as part of the history query API.
    #[allow(dead_code)]
    fn get(&self, index: usize) -> Option<ItemStats> {
        if let Some(ref histories) = self.histories {
            if index < histories.len() {
                let item = &histories[index];
                Some(item.clone())
            } else {
                None
            }
        } else {
            None
        }
    }

    /// Write a history entry.
    pub fn write_history(&mut self, history: &str) -> Result<()> {
        self.add(history);
        self.save()
    }

    /// Save the frecency store to the database.
    pub fn save(&mut self) -> Result<()> {
        self.promote_snapshot();
        if let Some(db) = &self.db {
            flush_changes(db, &self.pending)?;
            if let Some(store) = &mut self.store {
                Arc::make_mut(store).changed = false;
            }
        }
        Ok(())
    }

    /// Reload the frecency store from the database.
    pub fn reload(&mut self) -> Result<()> {
        let (Some(db), Some(store)) = (self.db.clone(), self.store.clone()) else {
            return Ok(());
        };
        flush_changes(&db, &self.pending)?;
        let snapshot =
            Self::load_reload_snapshot(&db, self.revision, store.half_life, self.script_epoch)?;
        let _ = self.apply_reload_snapshot(snapshot);
        Ok(())
    }

    pub(crate) fn request_reload<F>(&self, complete: F) -> bool
    where
        F: FnOnce(Result<FrecencyReloadSnapshot>) + Send + 'static,
    {
        let (Some(sender), Some(store)) = (&self.sender, &self.store) else {
            return false;
        };
        sender
            .send(FrecencyMsg::Reload {
                base_revision: self.revision,
                half_life: store.half_life,
                complete: Box::new(complete),
            })
            .is_ok()
    }

    fn load_reload_snapshot(
        db: &Db,
        base_revision: u64,
        half_life: f32,
        script_epoch: Option<f64>,
    ) -> Result<FrecencyReloadSnapshot> {
        let store = read_snapshot(
            &db.get_connection(),
            FrecencyStore {
                half_life,
                ..Default::default()
            },
            script_epoch,
        )?;
        Ok(FrecencyReloadSnapshot {
            base_revision,
            store: Arc::new(store),
        })
    }

    pub(crate) fn apply_reload_snapshot(
        &mut self,
        snapshot: FrecencyReloadSnapshot,
    ) -> FrecencyReloadApply {
        if self.revision != snapshot.base_revision {
            return FrecencyReloadApply::Stale;
        }
        self.deferred = None;
        self.store = Some(snapshot.store);
        self.histories = None;
        self.reset_index();
        self.bump_revision();
        FrecencyReloadApply::Applied
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    /// Save in background using the writer thread.
    pub fn save_background(&mut self) {
        if self.pending.lock().is_empty() {
            return;
        }
        if let Some(sender) = &self.sender
            && sender.send(FrecencyMsg::Save).is_ok()
        {
            return;
        }
        if let Err(err) = self.save() {
            tracing::warn!("frecency: saving visits failed: {err}");
        }
    }

    /// Reset the navigation index.
    pub fn reset_index(&mut self) {
        if let Some(ref histories) = self.histories {
            self.current_index = histories.len();
        } else {
            self.current_index = 0;
        }
    }

    /// Search for a path with the given prefix.
    pub fn search_prefix(&self, pattern: &str) -> Option<String> {
        let ctx = get_current_context();
        self.search_prefix_with_context(pattern, ctx.as_deref())
    }

    /// Force the store to be marked as changed.
    pub fn force_changed(&mut self) {
        self.promote_snapshot();
        if let Some(ref mut store) = self.store {
            Arc::make_mut(store).changed = true;
            self.bump_revision();
        }
    }

    /// Add a new entry to the frecency history.
    pub fn add(&mut self, history: &str) {
        if let Some(store) = &self.store {
            self.record_visit(DirectoryVisit {
                path: history.to_owned(),
                at: dsh_frecency::current_time_secs(),
                context: get_current_context(),
                half_life: store.half_life,
                legacy_since: self.script_epoch,
            });
        }
    }

    fn record_visit(&mut self, visit: DirectoryVisit) {
        self.promote_snapshot();
        if let Some(store) = &mut self.store {
            Arc::make_mut(store).add_at(&visit.path, visit.context.clone(), visit.at);
        }
        if let Some(startup) = &mut self.startup_visits {
            startup.push(visit);
        } else if self.db.is_some() {
            self.pending.lock().push(DirectoryChange::Visit(visit));
        }
        self.bump_revision();
    }

    /// Search for a recent path with the given prefix.
    pub fn search_recent_prefix(&self, pattern: &str) -> Option<String> {
        if let Some(store) = self.query_store() {
            let range = store.search_prefix_range(pattern);
            store
                .items
                .get(range)?
                .iter()
                .max_by(|a, b| a.cmp_recent(b))
                .map(|item| item.item.clone())
        } else {
            None
        }
    }

    /// Prune entries whose directory no longer exists, in memory and in the
    /// database: saves only upsert, so a row left behind would come back on
    /// the next load or reload.
    pub fn prune(&mut self) -> Result<()> {
        anyhow::ensure!(
            self.startup_visits.is_none(),
            "directory history is still loading"
        );
        self.snapshot()?;
        self.promote_snapshot();
        let Some(ref mut store) = self.store else {
            return Ok(());
        };
        let store = Arc::make_mut(store);
        let before: Vec<String> = store.items.iter().map(|item| item.item.clone()).collect();
        store.prune();
        let removed: Vec<String> = before
            .into_iter()
            .filter(|path| {
                store
                    .items
                    .binary_search_by(|item| item.item.as_str().cmp(path))
                    .is_err()
            })
            .collect();
        if !removed.is_empty() {
            self.bump_revision();
            if self.db.is_some() {
                self.pending.lock().push(DirectoryChange::Delete(removed));
            }
        }
        self.save()
    }

    /// Search for a path with context boosting.
    pub fn search_prefix_with_context(
        &self,
        pattern: &str,
        context: Option<&str>,
    ) -> Option<String> {
        if let Some(store) = self.query_store() {
            let range = store.search_prefix_range(pattern);
            store
                .items
                .get(range)?
                .iter()
                .max_by(|a, b| a.cmp_frecent_with_context(b, context))
                .map(|item| item.item.clone())
        } else {
            None
        }
    }

    /// Sort items by fuzzy match score.
    pub fn sort_by_match(&self, pattern: &str) -> Vec<ItemStats> {
        let ctx = get_current_context();
        self.sort_by_match_with_context(pattern, ctx.as_deref())
    }

    /// Sort items by fuzzy match score with context boosting.
    pub fn sort_by_match_with_context(
        &self,
        pattern: &str,
        context: Option<&str>,
    ) -> Vec<ItemStats> {
        let Some(store) = self.query_store() else {
            return Vec::new();
        };

        let estimated_matches = store.items.len() / 4;
        let mut results = Vec::with_capacity(estimated_matches.max(16));

        for item in store.items.iter() {
            if let Some((score, index)) = self.matcher.fuzzy_indices(&item.item, pattern)
                && score > 25
            {
                let mut item = item.clone();
                item.match_score = score;
                item.match_index = index;
                results.push(item);
            }
        }

        results.sort_by(|a, b| a.cmp_match_score_with_context(b, context).reverse());
        results
    }

    /// Get sorted items by the given method.
    pub fn sorted(&self, sort_method: &SortMethod) -> Vec<ItemStats> {
        if let Some(store) = self.query_store() {
            store.sorted(sort_method)
        } else {
            Vec::new()
        }
    }

    /// Print match scores for debugging.
    pub fn show_score(&self, pattern: &str) {
        for res in self.sort_by_match(pattern) {
            println!("'{}' match_score:{:?}", res.item, res.match_score);
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod background_reload_tests {
    use super::*;

    #[test]
    fn stale_reload_snapshot_does_not_overwrite_local_visit() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::new(dir.path().join("frecency.db")).unwrap();
        {
            let conn = db.get_connection();
            conn.execute(
                "INSERT INTO directory_snapshot \
                 (path, score, last_accessed, access_count, half_life, context) \
                 VALUES ('/remote', 1.0, 1, 1, 43200.0, NULL)",
                [],
            )
            .unwrap();
        }

        let mut history = FrecencyHistory::new();
        history.db = Some(db.clone());
        let snapshot = FrecencyHistory::load_reload_snapshot(
            &db,
            history.revision,
            history.store.as_ref().unwrap().half_life,
            None,
        )
        .unwrap();
        history.add("/local");

        assert_eq!(
            history.apply_reload_snapshot(snapshot),
            FrecencyReloadApply::Stale
        );
        assert!(
            history
                .store
                .as_ref()
                .unwrap()
                .items
                .iter()
                .any(|item| item.item == "/local")
        );
    }
}
