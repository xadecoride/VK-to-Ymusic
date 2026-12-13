//! Адаптер VK.
//!
//! Авторизация без ручного копирования чего-либо: пользователь входит
//! в аккаунт в окне WebView приложения, приложение забирает cookie
//! сессии (`remixsid` живёт неделями) и само минтит web-токен:
//!
//! ```text
//! POST https://login.vk.ru/?act=web_token   (version=1&app_id=6287487)
//!   -> { "data": { "access_token": "vk1.a...", "expires": ..., "user_id": ... } }
//! ```
//!
//! Токен живёт около 18 минут; при `error_code 5` он минтится заново
//! из тех же cookie автоматически, без участия пользователя.
//! Вызовы методов: `https://web.api.vk.ru/method/*` с `client_id=6287487`.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::domain::track::TrackQuery;
use crate::error::ProviderError;
use crate::snapshot::FetchedSnapshot;

const WEB_TOKEN_URL: &str = "https://login.vk.ru/?act=web_token";
const WEB_API: &str = "https://web.api.vk.ru/method";
pub const WEB_CLIENT_ID: &str = "6287487";
pub const WEB_API_VERSION: &str = "5.282";

/// Достаёт access_token из ответа web_token эндпоинта
/// (None, если сессия мертва: type != "okay").
pub fn parse_web_token_response(value: &serde_json::Value) -> Option<String> {
    if value.get("type").and_then(|v| v.as_str()) != Some("okay") {
        return None;
    }
    value
        .pointer("/data/access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn vk_error_code(value: &serde_json::Value) -> Option<i64> {
    value.pointer("/error/error_code").and_then(|v| v.as_i64())
}

pub struct VkProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
    cookie_header: String,
    cached_token: Mutex<Option<String>>,
}

impl VkProvider {
    /// `cookie_header` - строка Cookie из WebView после входа в VK
    /// (внутри обязателен remixsid).
    pub fn new(account: AccountKey, cookie_header: String) -> Self {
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
            cookie_header,
            cached_token: Mutex::new(None),
        }
    }

    fn http_client() -> Result<reqwest::Client, ProviderError> {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))
    }

    /// Минтит web-токен из cookie сессии (POST login.vk.ru/?act=web_token).
    pub async fn mint_token(&self) -> Result<String, ProviderError> {
        if self.cookie_header.is_empty() {
            return Err(ProviderError::AuthorizationRequired);
        }
        let client = Self::http_client()?;
        let resp = client
            .post(WEB_TOKEN_URL)
            .header("cookie", self.cookie_header.clone())
            .header("origin", "https://vk.ru")
            .header("referer", "https://vk.ru/")
            .header("content-type", "application/x-www-form-urlencoded")
            .body("version=1&app_id=6287487")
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
        parse_web_token_response(&value).ok_or(ProviderError::AuthorizationRequired)
    }

    async fn access_token(&self) -> Result<String, ProviderError> {
        if let Ok(guard) = self.cached_token.lock() {
            if let Some(t) = guard.as_ref() {
                return Ok(t.clone());
            }
        }
        let token = self.mint_token().await?;
        if let Ok(mut guard) = self.cached_token.lock() {
            *guard = Some(token.clone());
        }
        Ok(token)
    }

    async fn call_users_get(&self, token: &str) -> Result<Option<String>, ProviderError> {
        let client = Self::http_client()?;
        let resp = client
            .post(format!(
                "{WEB_API}/users.get?v={WEB_API_VERSION}&client_id={WEB_CLIENT_ID}"
            ))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!(
                "access_token={token}&v={WEB_API_VERSION}&fields=photo_50"
            ))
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
        if vk_error_code(&value) == Some(5) {
            return Err(ProviderError::AuthorizationRequired);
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

    /// Имя профиля текущего аккаунта. Токен минтится из cookie при
    /// необходимости; при протухшем токене (error_code 5) - повторный минт.
    pub async fn profile_name(&self) -> Result<Option<String>, ProviderError> {
        if self.cookie_header.is_empty() {
            return Ok(None);
        }
        for attempt in 0..2 {
            let token = if attempt == 0 {
                self.access_token().await?
            } else {
                let fresh = self.mint_token().await?;
                if let Ok(mut guard) = self.cached_token.lock() {
                    *guard = Some(fresh.clone());
                }
                fresh
            };
            match self.call_users_get(&token).await {
                Ok(name) => return Ok(name),
                Err(ProviderError::AuthorizationRequired) if attempt == 0 => continue,
                Err(e) => return Err(e),
            }
        }
        Err(ProviderError::AuthorizationRequired)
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
        // + audio.getPlaylists/audio.getPlaylistById через web-токен.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_web_token_response() {
        let ok = json!({"type": "okay", "data": {"access_token": "vk1.a.XYZ", "expires": 1, "user_id": 7}});
        assert_eq!(parse_web_token_response(&ok).as_deref(), Some("vk1.a.XYZ"));

        let dead = json!({"type": "error", "error": {"error_code": 5}});
        assert_eq!(parse_web_token_response(&dead), None);
    }
}
