//! Bound permission checks on the editor thread. Each REPL has one worker
//! slot. Its notification re-evaluates the latest input, never the old line.

use crate::completion::generators::filesystem::FileSystemContext;
use crate::completion::path::{PATH_CACHE_TTL, ShellPathPrefix};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;

struct Search {
    cancelled: AtomicBool,
    revision: u64,
    token: String,
    filesystem: FileSystemContext,
    // A completed miss must not schedule another search on its own refresh.
    result: OnceLock<(Instant, Option<String>)>,
}

pub(super) struct ExecutableGhost {
    notify: UnboundedSender<()>,
    search: RefCell<Option<Arc<Search>>>,
    pending: Cell<bool>,
}

impl ExecutableGhost {
    pub(super) fn new(notify: UnboundedSender<()>) -> Self {
        Self {
            notify,
            search: RefCell::default(),
            pending: Cell::default(),
        }
    }

    pub(super) fn begin_refresh(&self, revision: u64) {
        if let Some(search) = self.search.borrow().as_ref()
            && search.revision != revision
        {
            search.cancelled.store(true, Ordering::Relaxed);
        }
        self.pending.set(false);
    }

    pub(super) fn pending(&self) -> bool {
        self.pending.get()
    }

    pub(super) fn suggest(
        &self,
        revision: u64,
        token: &str,
        filesystem: &FileSystemContext,
    ) -> Option<String> {
        // A slow permission scan can outlive the listing TTL. Read the
        // result before requesting another listing or its own notification
        // could trigger an endless cycle of scans for the same edit.
        let mut slot = self.search.borrow_mut();
        let mut busy = false;
        if let Some(previous) = slot.as_ref() {
            let result = previous.result.get();
            busy = result.is_none();
            if previous.revision == revision
                && previous.token == token
                && previous.filesystem == *filesystem
            {
                let Some((finished, candidate)) = result else {
                    self.pending.set(true);
                    return None;
                };
                if finished.elapsed() < PATH_CACHE_TTL {
                    return candidate.clone();
                }
            }
        }

        let prefix = ShellPathPrefix::new(token, Some(filesystem)).ok()??;
        // Keep small listings immediately available to the next Right key.
        if prefix.len() <= 8 {
            return select(&prefix, token, filesystem, || false);
        }
        if busy {
            // Coalesce edits until the worker wakes the REPL.
            self.pending.set(true);
            return None;
        }

        let search = Arc::new(Search {
            cancelled: AtomicBool::new(false),
            revision,
            token: token.to_owned(),
            filesystem: filesystem.clone(),
            result: OnceLock::new(),
        });
        *slot = Some(search.clone());
        self.pending.set(true);
        let notify = self.notify.clone();
        tokio::task::spawn_blocking(move || {
            let candidate = select(&prefix, &search.token, &search.filesystem, || {
                search.cancelled.load(Ordering::Relaxed) || notify.is_closed()
            });
            let _ = search.result.set((Instant::now(), candidate));
            let _ = notify.send(());
        });
        None
    }
}

fn select(
    prefix: &ShellPathPrefix,
    token: &str,
    filesystem: &FileSystemContext,
    cancelled: impl Fn() -> bool,
) -> Option<String> {
    let candidate = prefix.select(token, |path| {
        if cancelled() {
            return false;
        }
        path.ends_with('/')
            || crate::environment::is_executable_file(
                &filesystem.lookup_directory(path, token.starts_with("~/")),
            )
    })?;
    candidate
        .strip_prefix(token)
        .filter(|suffix| !suffix.is_empty())?;
    Some(candidate)
}

#[tokio::test]
async fn finished_search_is_delivered_even_after_the_listing_expires() {
    let dir = tempfile::tempdir().unwrap();
    let filesystem = FileSystemContext::new(dir.path(), None);
    for i in 0..10 {
        std::fs::create_dir(dir.path().join(format!("tool{i}"))).unwrap();
    }
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let ghost = ExecutableGhost::new(tx);
    assert_eq!(ghost.suggest(0, "./tool", &filesystem), None);
    rx.recv().await.unwrap();
    // The test loader gives the initial caller a separate snapshot, so the
    // next cache read observes a different listing, just as after expiry.
    ghost.begin_refresh(0);
    assert_eq!(
        ghost.suggest(0, "./tool", &filesystem).as_deref(),
        Some("./tool0/")
    );
    assert!(!ghost.pending());
}

#[test]
fn pending_search_stays_pending_when_the_listing_is_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let filesystem = FileSystemContext::new(dir.path(), None);
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ghost = ExecutableGhost::new(tx);
    ghost.search.replace(Some(Arc::new(Search {
        cancelled: AtomicBool::new(false),
        revision: 0,
        token: "./tool".to_owned(),
        filesystem: filesystem.clone(),
        result: OnceLock::new(),
    })));
    ghost.begin_refresh(0);
    assert_eq!(ghost.suggest(0, "./tool", &filesystem), None);
    assert!(ghost.pending());
}
