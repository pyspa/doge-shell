//! One command-local PATH projection per REPL. The worker may outlive the
//! input that requested it, so only the current request can publish.

use super::CompletionRuntime;
use crate::completion::generators::system::{
    GLOBAL_SYSTEM_COMMAND_CACHE_TTL, SystemCommandScanStatus,
};
use crate::environment::{ExecutableScanOutcome, collect_executables_from_paths_with_status};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FAILED_SCAN_RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct ScopedPathScan {
    paths: Vec<PathBuf>,
    scan: u64,
    pending: bool,
    result: Option<(Instant, Arc<[String]>, bool)>,
}

impl ScopedPathScan {
    fn start_if_needed(&mut self, paths: &[PathBuf], now: Instant) -> Option<u64> {
        if self.paths == paths
            && (self.pending
                || self.result.as_ref().is_some_and(|(at, _, complete)| {
                    let ttl = if *complete {
                        GLOBAL_SYSTEM_COMMAND_CACHE_TTL
                    } else {
                        FAILED_SCAN_RETRY
                    };
                    now.saturating_duration_since(*at) < ttl
                }))
        {
            return None;
        }
        if self.paths != paths {
            self.paths = paths.to_vec();
            self.result = None;
        }
        self.scan = self
            .scan
            .checked_add(1)
            .expect("scoped PATH scan id overflow");
        self.pending = true;
        Some(self.scan)
    }

    fn publish(&mut self, scan: u64, result: ExecutableScanOutcome, now: Instant) -> bool {
        if self.scan != scan || !self.pending {
            return false;
        }
        self.pending = false;
        self.result = Some((now, result.names.into(), result.complete));
        true
    }

    fn status(&self) -> SystemCommandScanStatus {
        SystemCommandScanStatus {
            generation: self.scan,
            latest_scan: self.scan,
            pending: self.pending.then_some(self.scan),
            published: if !self.pending && self.result.is_some() {
                self.scan
            } else {
                0
            },
            complete: !self.pending && self.result.as_ref().is_some_and(|(_, _, ok)| *ok),
        }
    }
}

impl CompletionRuntime {
    pub(crate) fn scoped_path_status(&self) -> SystemCommandScanStatus {
        self.scoped_path.read().status()
    }

    /// Return one immutable, ordered name list. A missing result means that
    /// this request has no settled candidates yet. Only Tab records feedback.
    pub(crate) fn scoped_path_names(
        self: &Arc<Self>,
        paths: &[PathBuf],
        tab: bool,
    ) -> Option<(Arc<[String]>, bool)> {
        let (start, status, names) = {
            let mut state = self.scoped_path.write();
            let start = state.start_if_needed(paths, Instant::now());
            let names = if state.pending {
                None
            } else {
                state
                    .result
                    .as_ref()
                    .map(|(_, names, complete)| (names.clone(), *complete))
            };
            (start, state.status(), names)
        };
        if tab && status.pending.is_some() {
            self.record_scoped_path_request(status);
        }
        if let Some(scan) = start {
            let runtime = Arc::downgrade(self);
            let paths = paths.to_vec();
            if !self.submit_command(Box::new(move || {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                // Obsolete jobs in the bounded queue need not touch the disk.
                if runtime.scoped_path.read().scan != scan {
                    return;
                }
                let result = collect_executables_from_paths_with_status(&paths);
                let accepted = runtime
                    .scoped_path
                    .write()
                    .publish(scan, result, Instant::now());
                if accepted {
                    runtime.notify();
                }
            })) {
                let mut state = self.scoped_path.write();
                if state.scan == scan {
                    state.pending = false;
                    state.result = None;
                }
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_path_rejects_superseded_publications_and_retries_partial_scans() {
        let mut cache = ScopedPathScan::default();
        let start = Instant::now();
        let a = [PathBuf::from("first")];
        let b = [PathBuf::from("second")];
        let first = cache.start_if_needed(&a, start).unwrap();
        assert_eq!(cache.start_if_needed(&a, start), None);
        let second = cache.start_if_needed(&b, start).unwrap();
        let third = cache.start_if_needed(&a, start).unwrap();
        let result = |name: &str, complete| ExecutableScanOutcome {
            names: vec![name.into()],
            complete,
        };
        assert!(!cache.publish(second, result("wrong-path", true), start));
        assert!(!cache.publish(first, result("stale-scan", true), start));
        assert_eq!(cache.status().pending, Some(third));
        assert!(cache.publish(third, result("usable", false), start));
        assert!(!cache.status().complete);
        assert_eq!(cache.start_if_needed(&a, start), None);
        let retry_at = start + FAILED_SCAN_RETRY;
        let retry = cache.start_if_needed(&a, retry_at).unwrap();
        assert!(cache.publish(
            retry,
            ExecutableScanOutcome {
                names: vec![],
                complete: true
            },
            retry_at
        ));
        assert!(cache.status().complete);
        assert_eq!(
            cache.start_if_needed(&a, retry_at + GLOBAL_SYSTEM_COMMAND_CACHE_TTL / 2),
            None
        );
        assert!(
            cache
                .start_if_needed(&a, retry_at + GLOBAL_SYSTEM_COMMAND_CACHE_TTL)
                .is_some()
        );
    }
}
