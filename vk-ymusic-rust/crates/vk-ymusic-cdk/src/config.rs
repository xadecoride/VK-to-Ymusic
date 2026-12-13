//! Конфигурация ядра (инжектится хостом, не читается извне).

/// Конфигурация пула запросов.
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    pub global_rps: f64,
    pub global_burst: u32,
    pub global_concurrency: usize,
    pub queue_capacity: usize,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            global_rps: 4.0,
            global_burst: 4,
            global_concurrency: 4,
            queue_capacity: 256,
        }
    }
}

/// Политика повторов (единый тип — из модуля транспорта).
pub use crate::transport::retry::RetryPolicy;

/// Полная конфигурация SyncEngine.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub scheduler: SchedulerConfig,
    pub retry: RetryPolicy,
    pub snapshot_version: u32,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            scheduler: SchedulerConfig::default(),
            retry: RetryPolicy::default(),
            snapshot_version: crate::SCHEMA_VERSION,
        }
    }
}
