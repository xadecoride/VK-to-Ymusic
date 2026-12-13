//! Адаптер VK (заглушка: транспорта/сессий).
//!
//! Реальный транспорт: HTTP-эмуляция веб-клиента vk.com с cookie
//! session (remixsid, remixlang, remixstlid и др.) + официальный метод
//! audio.get / likes.getList / audio.getPlaylists для чтения, и
//! audio.add / audio.delete / audio.moveToPlaylist для записи.

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::domain::track::TrackQuery;
use crate::error::ProviderError;
use crate::snapshot::FetchedSnapshot;

pub struct VkProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
}

impl VkProvider {
    pub fn new(account: AccountKey) -> Self {
        let mut capabilities = ProviderCapabilities::default();
        capabilities.read_likes = true;
        capabilities.write_likes = true;
        capabilities.read_playlists = true;
        capabilities.create_playlists = true;
        capabilities.edit_playlists = true;
        capabilities.delete_playlists = true;
        capabilities.reorder_tracks = true;
        capabilities.idempotency_keys = false; // VK без нативных ключей
        capabilities.supports_search = true;
        Self {
            account,
            capabilities,
        }
    }
}

#[async_trait]
impl MusicProvider for VkProvider {
    fn provider_id(&self) -> ProviderId {
        ProviderId::Vk
    }

    fn account(&self) -> &AccountKey {
        &self.account
    }

    fn capabilities(&self) -> &ProviderCapabilities {
        &self.capabilities
    }

    async fn validate_session(&self, _cancel: CancellationToken) -> Result<AuthState, ProviderError> {
        // TODO: GET https://vk.com/al_audio.php?act=init_audio
        Ok(AuthState::Authorized)
    }

    async fn fetch_snapshot(&self, _cancel: CancellationToken) -> Result<FetchedSnapshot, ProviderError> {
        // TODO: пагинированный audio.get + likes.getList(type=audio)
        //       + audio.getPlaylists/audio.getPlaylistById
        unimplemented!("VkProvider::fetch_snapshot")
    }

    async fn apply_ops(&self, _batch: &OperationBatch, _cancel: CancellationToken) -> Result<BatchOutcome, ProviderError> {
        unimplemented!("VkProvider::apply_ops")
    }

    async fn search_tracks(&self, _query: &TrackQuery, _cancel: CancellationToken) -> Result<Vec<super::TrackCandidate>, ProviderError> {
        unimplemented!("VkProvider::search_tracks")
    }
}
