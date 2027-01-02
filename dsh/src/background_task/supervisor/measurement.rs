//! Worker token reports and their measurement coverage.
use super::Inner;

impl Inner {
    pub(super) fn record_tokens(&mut self, tokens: u64, requests: u64, unknown: u64, elapsed: u64) {
        self.tokens_reported = true;
        self.requests = requests;
        self.unknown_usage_requests = unknown;
        self.task.record_usage(0, tokens, 0, elapsed);
    }
    pub(super) fn token_measurement(&self) -> &'static str {
        if !self.tokens_reported || self.requests <= self.unknown_usage_requests {
            "unknown"
        } else if self.unknown_usage_requests > 0 {
            "partial"
        } else {
            "measured"
        }
    }
}
