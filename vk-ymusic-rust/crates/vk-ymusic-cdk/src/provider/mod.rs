//! Провайдеры: порт `MusicProvider` и capability-модель.

pub mod capabilities;
pub mod vk;
pub mod youtube;

pub use capabilities::{ProviderCapabilities, ProviderId};
pub use crate::domain::account::AuthState;
pub use crate::domain::operation::{BatchOutcome, OperationBatch};
pub use crate::domain::track::TrackQuery;
pub use crate::error::{ProviderError, ProviderRejection};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::domain::account::AccountKey;
use crate::snapshot::FetchedSnapshot;

/// Версия публичного VK API (методы web.api.vk.ru используют WEB_API_VERSION).
pub const VK_API_VERSION: &str = "5.131";

/// Один кандидат на совпадение из поиска.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackCandidate {
    pub track: crate::domain::track::Track,
    pub source: CandidateSource,
    pub relevance: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum CandidateSource {
    Search,
    LocalCatalog,
    SnapshotImport,
}

/// Порт провайдера музыки. Все методы async + Send + Sync.
#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn provider_id(&self) -> ProviderId;

    fn account(&self) -> &AccountKey;

    fn capabilities(&self) -> &ProviderCapabilities;

    /// Проверка живости сессии.
    async fn validate_session(&self, cancel: CancellationToken) -> Result<AuthState, ProviderError>;

    /// Получение полного слепка медиатеки.
    async fn fetch_snapshot(&self, cancel: CancellationToken) -> Result<FetchedSnapshot, ProviderError>;

    /// Применение батча операций (не атомарно удалённо!).
    async fn apply_ops(
        &self,
        batch: &OperationBatch,
        cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError>;

    /// Поиск треков (только если провайдер поддерживает поиск).
    async fn search_tracks(
        &self,
        query: &TrackQuery,
        cancel: CancellationToken,
    ) -> Result<Vec<TrackCandidate>, ProviderError>;

    /// Поиск по произвольной строке с опциональным фильтром песен.
    /// Нужен движку для фолбэков по slowed/reverb/sped up.
    async fn search_text(
        &self,
        _query_text: &str,
        _songs_only: bool,
        _cancel: CancellationToken,
    ) -> Result<Vec<TrackCandidate>, ProviderError> {
        Err(ProviderError::Unsupported)
    }
}
