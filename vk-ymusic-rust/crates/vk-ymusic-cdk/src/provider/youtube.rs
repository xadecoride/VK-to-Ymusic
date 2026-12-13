//! Адаптер YouTube Music.
//!
//! Авторизация по cookie из WebView приложения: SAPISID живёт долго,
//! а заголовок SAPISIDHASH пересчитывается из него на каждый запрос
//! (SHA1 от "<ts> <sapisid> <origin>"). Проверка сессии - InnerTube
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
    "https://music.youtube.com/youtubei/v1/account/account_menu";
const API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";

/// Значение для SAPISIDHASH: сначала __Secure-3PAPISID, затем запасные SAPISID-варианты.
pub fn sapisid_from_cookie(headers: &HashMap<String, String>) -> Option<String> {
    let cookie = headers.get("cookie")?;
    cookie_value(cookie, "__Secure-3PAPISID")
        .or_else(|| cookie_value(cookie, "SAPISID"))
        .or_else(|| cookie_value(cookie, "__Secure-1PAPISID"))
        .map(str::to_owned)
}

/// Дата в формате yyyymmdd из unix-секунд (для clientVersion вида 1.20261025.12.00).
pub fn date_stamp_from_unix(secs: u64) -> String {
    // Алгоритм civil-from-days (Hinnant): days -> y/m/d без календаря системы.
    let z = (secs / 86_400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}{m:02}{d:02}")
}

/// Ищет accountName рекурсивно (не зависит от точной структуры ответа).
pub fn find_account_name(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(account) = map.get("accountName") {
                if let Some(text) = account
                    .pointer("/runs/0/text")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    return Some(text.to_owned());
                }
            }
            for child in map.values() {
                if let Some(found) = find_account_name(child) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(find_account_name),
        _ => None,
    }
}

/// Достаёт VISITOR_DATA из ytcfg главной страницы (нужен для InnerTube).
pub fn parse_visitor_data(html: &str) -> Option<String> {
    let marker = "\"VISITOR_DATA\"";
    let start = html.find(marker)? + marker.len();
    let rest = &html[start..];
    let quote_start = rest.find('"')? + 1;
    let rest = &rest[quote_start..];
    let quote_end = rest.find('"')?;
    let value = &rest[..quote_end];
    if value.is_empty() {
        None
    } else {
        Some(value.to_owned())
    }
}

/// Пересчитывает SAPISIDHASH из cookie SAPISID.
pub fn sapisid_hash(headers: &HashMap<String, String>) -> Option<String> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    sapisid_hash_at(headers, ts)
}

fn sapisid_hash_at(headers: &HashMap<String, String>, ts: u64) -> Option<String> {
    let sapisid = sapisid_from_cookie(headers)?;
    let mut hasher = Sha1::new();
    // Порядок важен: "<ts> <sapisid> <origin>".
    hasher.update(format!("{ts} {sapisid} {ORIGIN}"));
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
        let user_agent = self
            .headers
            .get("user-agent")
            .cloned()
            .unwrap_or_else(|| "Mozilla/5.0".into());

        // Visitor id обязателен для InnerTube: без него сервер отдаёт
        // гостевое меню даже с валидными cookie. Добываем с главной
        // страницы (VISITOR_DATA в ytcfg), как это делает веб-клиент.
        let visitor = match self.headers.get("x-goog-visitor-id") {
            Some(v) if !v.is_empty() => Some(v.clone()),
            _ => {
                let page = client
                    .get(ORIGIN)
                    .header("cookie", cookie.clone())
                    .header("user-agent", user_agent.clone())
                    .send()
                    .await
                    .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))?;
                if page.status().is_success() {
                    let html = page.text().await.unwrap_or_default();
                    parse_visitor_data(&html)
                } else {
                    None
                }
            }
        };

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let client_version = format!("1.{}.01.00", date_stamp_from_unix(now_secs));

        let mut req = client
            .post(format!("{ACCOUNT_MENU_URL}?alt=json&key={API_KEY}"))
            .header("authorization", authorization)
            .header("cookie", cookie)
            .header("x-goog-authuser", authuser)
            .header("x-youtube-client-name", "67")
            .header("x-youtube-client-version", "1.20261025.12.00")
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
                    "clientVersion": client_version,
                    "hl": "en",
                    "gl": "US"
                },
                "user": {}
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
        // Сначала рекурсивный поиск (устойчив к смене структуры),
        // затем классический путь как запасной вариант.
        let text = find_account_name(&value).or_else(|| {
            value
                .pointer("/actions/0/openPopupAction/popup/multiPageMenuRenderer/header/activeAccountHeaderRenderer/accountName/runs/0/text")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        });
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
    fn prefers_3p_sapisid_and_finds_account_name_recursively() {
        let mut h = HashMap::new();
        h.insert(
            "cookie".into(),
            "SAPISID=one; __Secure-3PAPISID=three".into(),
        );
        assert_eq!(sapisid_from_cookie(&h).as_deref(), Some("three"));

        let v = serde_json::json!({
            "actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {
                "sections": [],
                "header": {"activeAccountHeaderRenderer": {
                    "accountName": {"runs": [{"text": "Some User"}]}
                }}
            }}}}]
        });
        assert_eq!(find_account_name(&v).as_deref(), Some("Some User"));

        let guest = serde_json::json!({"sections": [{"items": []}]});
        assert_eq!(find_account_name(&guest), None);
    }

    #[test]
    fn parses_visitor_data_and_date_stamp() {
        let html = r#"ytcfg.set({"VISITOR_DATA":"CgtAbc123","OTHER":1});"#;
        assert_eq!(parse_visitor_data(html).as_deref(), Some("CgtAbc123"));
        // 1700000000 = 2023-11-14
        assert_eq!(date_stamp_from_unix(1_700_000_000), "20231114");
    }

    #[test]
    fn finds_cookie_value() {
        assert_eq!(cookie_value("SID=1; SAPISID=xyz; A=B", "SAPISID"), Some("xyz"));
        assert_eq!(cookie_value("SID=1", "SAPISID"), None);
    }

    #[test]
    fn sapisidhash_matches_known_vector() {
        // sha1("1700000000 abc123 https://music.youtube.com")
        let mut h = HashMap::new();
        h.insert("cookie".into(), "SID=1; SAPISID=abc123".into());
        assert_eq!(
            sapisid_hash_at(&h, 1_700_000_000).as_deref(),
            Some("SAPISIDHASH 1700000000_597a8411c1c01f9c14cea84b6ec377b76d93be6e")
        );
    }
}
