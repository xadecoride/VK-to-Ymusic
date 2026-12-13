//! Экспоненциальный backoff с полным jitter.

use std::time::Duration;

use rand::Rng;

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub total_budget: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 6,
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(16),
            total_budget: Duration::from_secs(300),
        }
    }
}

impl RetryPolicy {
    pub fn max_backoff(&self, retry_index: u32) -> Duration {
        let factor = (1_u64
            .checked_shl(retry_index.min(31))
            .unwrap_or(u64::MAX))
        .min(u32::MAX as u64) as u32;
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }

    /// Полный jitter: U(0, max_backoff).
    pub fn backoff_with_jitter(&self, retry_index: u32) -> Duration {
        let max = self.max_backoff(retry_index);
        let nanos = max.as_nanos() as u64;
        let jittered = rand::rng().random_range(0..=nanos);
        Duration::from_nanos(jittered)
    }
}
