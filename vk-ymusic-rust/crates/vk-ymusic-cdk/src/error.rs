//! Типизированные ошибки публичного API CDK.

use std::time::Duration;

/// Ошибки сетевого транспорта.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("connection failed: {0}")]
    Connect(String),

    #[error("request timed out after {0:?}")]
    Timeout(Duration),

    #[error("response status {status}")]
    HttpStatus { status: u16 },

    #[error("invalid response body: {0}")]
    InvalidBody(String),

    #[error("malformed cookie/session data")]
    InvalidSession,

    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
}

/// Причины отклонения операции провайдером.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderRejection {
    /// Семантический конфликт (например, ревизия изменилась).
    RevisionConflict,
    /// Ограничение сервиса (лимит, капча и т.п.).
    Throttled,
    /// Запись применилась, но результат неизвестен.
    UnknownOutcome,
}

/// Ошибки конкретного музыкального провайдера.
#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("authorization required")]
    AuthorizationRequired,

    #[error("insufficient permissions")]
    Forbidden,

    #[error("provider requires user action")]
    UserActionRequired,

    #[error("rate limited: retry after {retry_after:?}")]
    RateLimited {
        retry_after: Option<Duration>,
    },

    #[error("request timed out")]
    Timeout,

    #[error("provider unavailable")]
    Unavailable,

    #[error("provider data changed (revision conflict)")]
    RevisionConflict,

    #[error("operation is not supported by this provider")]
    Unsupported,

    #[error("invalid provider response")]
    InvalidResponse,

    #[error("operation result is unknown")]
    UnknownWriteOutcome,

    #[error("operation cancelled")]
    Cancelled,

    #[error(transparent)]
    Transport(#[from] TransportError),
}

/// Ошибки локального хранилища.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("snapshot not found: {0}")]
    SnapshotNotFound(String),

    #[error("snapshot corrupt: {0}")]
    Corrupt(String),

    #[error("secure storage unavailable: {0}")]
    Keyring(String),
}

/// Ошибки синхронизации верхнего уровня.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error("snapshot is incomplete")]
    IncompleteSnapshot,

    #[error("sync plan is stale, re-run preview")]
    StalePlan,

    #[error("operation requires confirmation")]
    ConfirmationRequired,

    #[error("worker failed")]
    Worker(#[source] tokio::task::JoinError),

    #[error("synchronization cancelled")]
    Cancelled,
}
