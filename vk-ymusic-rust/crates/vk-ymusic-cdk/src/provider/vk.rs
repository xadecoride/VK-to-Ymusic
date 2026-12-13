//! Адаптер VK.
//!
//! Авторизация — как в рабочем Python-скрипте: `access_token` из cURL
//! запроса `eventHub.getToken` (web-клиент vk.com) или cookie сессии.
//! Проверка — `users.get`; чтение — `audio.get` / `likes.getList` /
//! `audio.getPlaylists`, запись — `audio.add/delete/moveToPlaylist`.

use std::time::Duration;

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
    token: Option<String>,
}

impl VkProvider {
    pub fn new(account: AccountKey, token: Option<String>) -> Self {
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
            token,
        }
    }

    /// Имя профиля из `users.get` (None = токена нет).
    pub async fn profile_name(&self) -> Result<Option<String>, ProviderError> {
        let token = match &self.token {
            Some(t) if !t.is_empty() => t.clone(),
            _ => return Ok(None),
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;
        let resp = client
            .get("https://api.vk.com/method/users.get")
            .query(&[("access_token", token.as_str()), ("v", crate::provider::VK_API_VERSION)])
            .send()
            .await
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;
        if !resp.status().is_success() {
            return Err(ProviderError::Unavailable);
        }
        let value: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;
        if let Some(code) = value.pointer("/error/error_code").and_then(|v| v.as_i64()) {
            return Err(if code == 5 {
                ProviderError::AuthorizationRequired
            } else {
                ProviderError::Unavailable
            });
        }
        let first = value
            .pointer("/response/0/first_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let last = value
            .pointer("/response/0/last_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let name = format!("{} {}", first.trim(), last.trim()).trim().to_owned();
        Ok(Some(name))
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

    async fn validate_session(
        &self,
        _cancel: CancellationToken,
    ) -> Result<AuthState, ProviderError> {
        match self.profile_name().await? {
            Some(_) => Ok(AuthState::Authorized),
            None => Ok(AuthState::AuthorizationRequired),
        }
    }

    async fn fetch_snapshot(
        &self,
        _cancel: CancellationToken,
    ) -> Result<FetchedSnapshot, ProviderError> {
        // TODO: audio.get (добавленные) + likes.getList(type=audio)
        // + audio.getPlaylists/audio.getPlaylistById, как --vk-full в Python.
        unimplemented!("VkProvider::fetch_snapshot")
    }

    async fn apply_ops(
        &self,
        _batch: &OperationBatch,
        _cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError> {
        unimplemented!("VkProvider::apply_ops")
    }

    async fn search_tracks(
        &self,
        _query: &TrackQuery,
        _cancel: CancellationToken,
    ) -> Result<Vec<super::TrackCandidate>, ProviderError> {
        unimplemented!("VkProvider::search_tracks")
    }
}
