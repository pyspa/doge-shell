//! Session-local, display-only results. No worker authority crosses replacement.
use super::{TaskHandle, TaskStatus, active};
use dsh_types::background_task::BudgetUsage;
use serde::Serialize;
use std::collections::VecDeque;

const LIMIT: usize = 10;

#[derive(Default, Serialize)]
pub(crate) struct History(VecDeque<ResultEntry>);

#[derive(Serialize)]
struct ResultEntry {
    task_id: String,
    state: TaskStatus,
    ok: bool,
    usage: BudgetUsage,
    tokens_reported: bool,
    requests: u64,
    unknown_usage_requests: u64,
    token_measurement: &'static str,
    output_truncated: bool,
    display_truncated: bool,
    #[serde(skip)]
    output: String,
}

impl TaskHandle {
    pub(in crate::background_task) fn matches_id(&self, id: &str) -> bool {
        self.shared.inner.lock().task.task_id() == id
    }
}

impl History {
    // Terminal state can precede reap and the final reader flush. Never wait
    // for a live supervisor or call status() on a read-only history lookup.
    pub(in crate::background_task) fn collect_finished(&mut self, current: Option<&TaskHandle>) {
        let Some(task) = current else { return };
        if task
            .thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
            || self
                .0
                .front()
                .is_some_and(|entry| task.matches_id(&entry.task_id))
        {
            return;
        }
        let inner = task.shared.inner.lock();
        let state = inner.task.status();
        if active(state) {
            return;
        }
        let task_id = inner.task.task_id().to_owned();
        let ok = state == TaskStatus::Completed && inner.completed_ok == Some(true);
        let usage = inner.task.usage();
        let tokens_reported = inner.tokens_reported;
        let requests = inner.requests;
        let unknown_usage_requests = inner.unknown_usage_requests;
        let token_measurement = inner.token_measurement();
        drop(inner);
        let (output, display_truncated) = task.display_output();
        if self.0.len() == LIMIT {
            self.0.pop_back();
        }
        self.0.push_front(ResultEntry {
            task_id,
            state,
            ok,
            usage,
            tokens_reported,
            requests,
            unknown_usage_requests,
            token_measurement,
            output_truncated: task.shared.output.lock().truncated,
            display_truncated,
            output,
        });
    }

    pub(in crate::background_task) fn output(&self, id: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|entry| entry.task_id == id)
            .map(|entry| entry.output.as_str())
    }
}
