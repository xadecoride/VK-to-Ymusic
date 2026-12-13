//! Адаптер Яндекс Музыки (заглушка: транспорта/сессий).
//!
//! Транспорт: HTTP с cookie Session_id / sessionid2 / yandexuid,
//! заголовок X-Yandex-Music-Client (web), обращение к
//! https://music.yandex.ru/handlers/... (library.js, playlists.js,
//! search.js) и к API https://api.music.yandex.net/... .

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::domain::track::TrackQuery;
use crate::error::ProviderError;
use crate::snapshot::FetchedSnapshot;

pub struct YandexMusicProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
}

impl YandexMusicProvider {
    pub fn new(account: AccountKey) -> Self {
        let mut capabilities = ProviderCapabilities::default();
        capabilities.read_likes = true;
        capabilities.write_likes = true;
        capabilities.read_playlists = true;
        capabilities.create_playlists = true;
        capabilities.edit_playlists = true;
        capabilities.delete_playlists = true;
        capabilities.reorder_tracks = true;
        capabilities.idempotency_keys = false;
        capabilities.supports_search = true;
        Self {
            account,
            capabilities,
        }
    }
}

#[async_trait]
impl MusicProvider for YandexMusicProvider {
    fn provider_id(&self) -> ProviderId {
        ProviderId::Ymusic
    }

    fn account(&self) -> &AccountKey {
        &self.account
    }

    fn capabilities(&self) -> &ProviderCapabilities {
        &self.capabilities
    }

    async fn validate_session(&self, _cancel: CancellationToken) -> Result<AuthState, ProviderError> {
        // TODO: GET https://music.yandex.ru/handlers/account.js
        Ok(AuthState::Authorized)
    }

    async fn fetch_snapshot(&self, _cancel: CancellationToken) -> Result<FetchedSnapshot, ProviderError> {
        // TODO: handler library.js(owner=..., filter=likes/playlists)
        unimplemented!("YandexMusicProvider::fetch_snapshot")
    }

    async fn apply_ops(&self, _batch: &OperationBatch, _cancel: CancellationToken) -> Result<BatchOutcome, ProviderError> {
        unimplemented!("YandexMusicProvider::apply_ops")
    }

    async fn search_tracks(&self, _query: &TrackQuery, _cancel: CancellationToken) -> Result<Vec<super::TrackCandidate>, ProviderError> {
        unimplemented!("YandexMusicProvider::search_tracks")
    }
}
