//! Адаптер YouTube Music.
//!
//! Авторизация по cookie из WebView приложения: SAPISID живёт долго,
//! а заголовок SAPISIDHASH пересчитывается из него на каждый запрос
//! (SHA1 от "<ts> <origin> <sapisid>"). Проверка сессии - InnerTube
//! `account/account_menu` - возвращает имя аккаунта.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use sha1::{Digest, Sha1};
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::domain::track::TrackQuery;
use crate::error::ProviderError;
use crate::snapshot::FetchedSnapshot;

/// Достаёт значение cookie по имени из строки Cookie.
pub fn cookie_value<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|part| {
        let part = part.trim();
        part.strip_prefix(&format!("{name}="))
    })
}

const ORIGIN: &str = "https://music.youtube.com";
const ACCOUNT_MENU_URL: &str =
    "https://music.youtube.com/youtubei/v1/account/account_menu?prettyPrint=false";
const API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dZFVfPV4SxWI2FbA";

/// Пересчитывает SAPISIDHASH из cookie SAPISID.
pub fn sapisid_hash(headers: &HashMap<String, String>) -> Option<String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    sapisid_hash_at(headers, ts)
}

fn sapisid_hash_at(headers: &HashMap<String, String>, ts: u64) -> Option<String> {
    let cookie = headers.get("cookie")?;
    let sapisid = cookie_value(cookie, "SAPISID")?;
    let mut hasher = Sha1::new();
    hasher.update(format!("{ts} {ORIGIN} {sapisid}"));
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("SAPISIDHASH {ts}_{hex}"))
}

pub struct YoutubeMusicProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
    headers: HashMap<String, String>,
}

impl YoutubeMusicProvider {
    pub fn new(account: AccountKey, headers: HashMap<String, String>) -> Self {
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
            headers,
        }
    }

    /// Имя аккаунта из ответа account_menu (None = не авторизован).
    pub async fn account_name(&self) -> Result<Option<String>, ProviderError> {
        let cookie = match self.headers.get("cookie") {
            Some(c) if !c.is_empty() => c.clone(),
            _ => return Ok(None),
        };
        let authorization = sapisid_hash(&self.headers)
            .or_else(|| self.headers.get("authorization").cloned())
            .ok_or(ProviderError::InvalidResponse)?;

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;

        let authuser = self
            .headers
            .get("x-goog-authuser")
            .cloned()
            .unwrap_or_else(|| "0".into());
        let visitor = self.headers.get("x-goog-visitor-id").cloned();
        let user_agent = self
            .headers
            .get("user-agent")
            .cloned()
            .unwrap_or_else(|| "Mozilla/5.0".into());

        let mut req = client
            .post(format!("{ACCOUNT_MENU_URL}&key={API_KEY}"))
            .header("authorization", authorization)
            .header("cookie", cookie)
            .header("x-goog-authuser", authuser)
            .header("content-type", "application/json")
            .header("origin", ORIGIN)
            .header("referer", "https://music.youtube.com/")
            .header("user-agent", user_agent);
        if let Some(v) = visitor {
            req = req.header("x-goog-visitor-id", v);
        }
        let body = serde_json::json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": "1.20261025.12.00",
                    "hl": "en",
                    "gl": "US"
                }
            }
        });
        let resp = req.json(&body).send().await.map_err(|e| {
            ProviderError::Transport(crate::error::TransportError::Reqwest(e))
        })?;

        if resp.status() == reqwest::StatusCode::UNAUTHORIZED
            || resp.status() == reqwest::StatusCode::FORBIDDEN
        {
            return Err(ProviderError::AuthorizationRequired);
        }
        if !resp.status().is_success() {
            return Err(ProviderError::Unavailable);
        }

        let value: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;
        let text = value
            .pointer("/actions/0/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer/accountName/runs/0/text")
            .and_then(|v| v.as_str())
            .map(str::to_owned);
        Ok(text)
    }
}

#[async_trait]
impl MusicProvider for YoutubeMusicProvider {
    fn provider_id(&self) -> ProviderId {
        ProviderId::YoutubeMusic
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
        match self.account_name().await? {
            Some(_) => Ok(AuthState::Authorized),
            None => Ok(AuthState::AuthorizationRequired),
        }
    }

    async fn fetch_snapshot(
        &self,
        _cancel: CancellationToken,
    ) -> Result<FetchedSnapshot, ProviderError> {
        // TODO: InnerTube browse понравившихся и библиотеки.
        unimplemented!("YoutubeMusicProvider::fetch_snapshot")
    }

    async fn apply_ops(
        &self,
        _batch: &OperationBatch,
        _cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError> {
        // TODO: InnerTube like/like с likeStatus=LIKE.
        unimplemented!("YoutubeMusicProvider::apply_ops")
    }

    async fn search_tracks(
        &self,
        _query: &TrackQuery,
        _cancel: CancellationToken,
    ) -> Result<Vec<super::TrackCandidate>, ProviderError> {
        // TODO: InnerTube search с фильтром songs.
        unimplemented!("YoutubeMusicProvider::search_tracks")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cookie_value() {
        assert_eq!(cookie_value("SID=1; SAPISID=xyz; A=B", "SAPISID"), Some("xyz"));
        assert_eq!(cookie_value("SID=1", "SAPISID"), None);
    }

    #[test]
    fn sapisidhash_matches_known_vector() {
        // sha1("1700000000 https://music.youtube.com abc123")
        let mut h = HashMap::new();
        h.insert("cookie".into(), "SID=1; SAPISID=abc123".into());
        assert_eq!(
            sapisid_hash_at(&h, 1_700_000_000).as_deref(),
            Some("SAPISIDHASH 1700000000_a17d47db3103e2a49c91dea0ac7cbe1d4e6fc993")
        );
    }
}
