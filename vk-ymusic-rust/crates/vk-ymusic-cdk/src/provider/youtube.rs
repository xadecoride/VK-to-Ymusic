//! Адаптер YouTube Music.
//!
//! Авторизация по cookie из WebView приложения: SAPISID живёт долго,
//! а заголовок SAPISIDHASH пересчитывается из него на каждый запрос
//! (SHA1 от "<ts> <sapisid> <origin>"). Проверка сессии - InnerTube
//! `account/account_menu` - возвращает имя аккаунта.
//! Поиск - InnerTube `search` с фильтром песен, лайки - `like/like`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use sha1::{Digest, Sha1};
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId, TrackCandidate};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{
    BatchOutcome, OperationBatch, OperationKind, OperationOutcome, OperationStatus,
};
use crate::domain::track::{
    AlbumMetadata, ArtistCredit, ArtistRole, Track, TrackKey, TrackQuery, TrackVersion,
};
use crate::error::{ProviderError, ProviderRejection};
use crate::snapshot::FetchedSnapshot;

const ORIGIN: &str = "https://music.youtube.com";
const API_BASE: &str = "https://music.youtube.com/youtubei/v1";
const API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";
/// Фильтр поиска только песен (params из InnerTube search).
const SONGS_FILTER_PARAMS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";

/// Достаёт значение cookie по имени из строки Cookie.
pub fn cookie_value<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|part| {
        let part = part.trim();
        part.strip_prefix(&format!("{name}="))
    })
}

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

fn detect_version(title: &str) -> TrackVersion {
    let t = title.to_lowercase();
    if t.contains("instrumental") {
        TrackVersion::Instrumental
    } else if t.contains("acoustic") {
        TrackVersion::Acoustic
    } else if t.contains("live") {
        TrackVersion::Live
    } else if t.contains("remix") {
        TrackVersion::Remix { remixer: None }
    } else if t.contains("radio edit") {
        TrackVersion::RadioEdit
    } else if t.contains("extended") {
        TrackVersion::Extended
    } else if t.contains("remaster") {
        TrackVersion::Remastered { year: None }
    } else {
        TrackVersion::Studio
    }
}

/// Парсит длительность вида "3:45" или "1:02:30" в миллисекунды.
pub fn parse_duration_text(text: &str) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    for part in text.split(':') {
        let n: u64 = part.trim().parse().ok()?;
        total = total.checked_mul(60)?.checked_add(n)?;
    }
    u32::try_from(total.checked_mul(1000)?).ok()
}

fn flex_runs_text(item: &serde_json::Value, index: usize) -> String {
    let path = format!(
        "/flexColumns/{index}/musicResponsiveListItemFlexColumnRenderer/text/runs"
    );
    match item.pointer(&path).and_then(|v| v.as_array()) {
        Some(runs) => runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .concat(),
        None => String::new(),
    }
}

fn artists_at(item: &serde_json::Value, index: usize) -> Vec<String> {
    let path = format!(
        "/flexColumns/{index}/musicResponsiveListItemFlexColumnRenderer/text/runs"
    );
    let runs = match item.pointer(&path).and_then(|v| v.as_array()) {
        Some(r) => r.clone(),
        None => return vec![],
    };
    let mut names: Vec<String> = Vec::new();
    for run in &runs {
        let has_nav = run.get("navigationEndpoint").is_some();
        if has_nav {
            if let Some(text) = run.get("text").and_then(|t| t.as_str()) {
                let text = text.trim();
                if !text.is_empty() {
                    names.push(text.to_owned());
                }
            }
        }
    }
    if names.is_empty() {
        let joined = flex_runs_text(item, index);
        let joined = joined.trim();
        if !joined.is_empty() {
            names.push(joined.to_owned());
        }
    }
    names
}

fn find_video_id(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(id) = map.get("videoId").and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    return Some(id.to_owned());
                }
            }
            if let Some(id) = map.get("playlistItemData").and_then(|d| d.get("videoId")).and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    return Some(id.to_owned());
                }
            }
            map.values().find_map(find_video_id)
        }
        serde_json::Value::Array(items) => items.iter().find_map(find_video_id),
        _ => None,
    }
}

fn track_from_list_item(item: &serde_json::Value) -> Option<Track> {
    let video_id = find_video_id(item)?;
    let title = flex_runs_text(item, 0).trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let artist_names = artists_at(item, 1);
    let duration_ms = item
        .pointer("/fixedColumns/0/musicResponsiveListItemFixedColumnRenderer/text/runs/0/text")
        .and_then(|v| v.as_str())
        .and_then(parse_duration_text)
        .or_else(|| parse_duration_text(&flex_runs_text(item, 3)))
        .or_else(|| parse_duration_text(&flex_runs_text(item, 2)));
    let album_text = flex_runs_text(item, 2);
    let album = if parse_duration_text(&album_text).is_some() || album_text.trim().is_empty() {
        None
    } else {
        Some(AlbumMetadata {
            title: album_text.trim().to_owned(),
            provider_album_id: None,
        })
    };
    let version = detect_version(&title);

    Some(Track {
        key: TrackKey {
            provider: ProviderId::YoutubeMusic,
            remote_id: video_id,
            namespace: None,
        },
        title,
        artists: artist_names
            .into_iter()
            .map(|name| ArtistCredit {
                name,
                provider_artist_id: None,
                role: ArtistRole::Primary,
            })
            .collect(),
        album,
        duration_ms,
        isrc: None,
        version,
        explicit: None,
        available: true,
    })
}

fn collect_list_items(value: &serde_json::Value, out: &mut Vec<Track>, seen: &mut HashSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(renderer) = map.get("musicResponsiveListItemRenderer") {
                if let Some(track) = track_from_list_item(renderer) {
                    if seen.insert(track.key.remote_id.clone()) {
                        out.push(track);
                    }
                }
            }
            for child in map.values() {
                collect_list_items(child, out, seen);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_list_items(item, out, seen);
            }
        }
        _ => {}
    }
}

/// Парсит список треков из любого InnerTube ответа (поиск, плейлист).
pub fn parse_list_items(value: &serde_json::Value) -> Vec<Track> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    collect_list_items(value, &mut out, &mut seen);
    out
}

fn find_continuation_token(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(token) = map
                .get("continuation")
                .and_then(|v| v.as_str())
                .filter(|s| s.len() > 16)
            {
                return Some(token.to_owned());
            }
            for child in map.values() {
                if let Some(found) = find_continuation_token(child) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => items.iter().find_map(find_continuation_token),
        _ => None,
    }
}

pub struct YoutubeMusicProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
    headers: HashMap<String, String>,
    visitor_cache: Mutex<Option<String>>,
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
            visitor_cache: Mutex::new(None),
        }
    }

    fn http_client() -> Result<reqwest::Client, ProviderError> {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .build()
            .map_err(|e| ProviderError::Transport(crate::error::TransportError::Reqwest(e)))
    }

    fn user_agent(&self) -> String {
        self.headers
            .get("user-agent")
            .cloned()
            .unwrap_or_else(|| "Mozilla/5.0".into())
    }

    async fn visitor_id(
        &self,
        client: &reqwest::Client,
        cookie: &str,
    ) -> Option<String> {
        if let Some(v) = self.headers.get("x-goog-visitor-id").filter(|s| !s.is_empty()) {
            return Some(v.clone());
        }
        if let Ok(guard) = self.visitor_cache.lock() {
            if let Some(v) = guard.as_ref() {
                return Some(v.clone());
            }
        }
        let resp = client
            .get(ORIGIN)
            .header("cookie", cookie)
            .header("user-agent", self.user_agent())
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let html = resp.text().await.ok()?;
        let visitor = parse_visitor_data(&html);
        if let Some(v) = &visitor {
            if let Ok(mut guard) = self.visitor_cache.lock() {
                *guard = Some(v.clone());
            }
        }
        visitor
    }

    /// POST в InnerTube с актуальной подписью и visitor id.
    async fn post_inner_tube(
        &self,
        endpoint: &str,
        extra: serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let cookie = match self.headers.get("cookie") {
            Some(c) if !c.is_empty() => c.clone(),
            _ => return Err(ProviderError::AuthorizationRequired),
        };
        let authorization = sapisid_hash(&self.headers)
            .or_else(|| self.headers.get("authorization").cloned())
            .ok_or(ProviderError::AuthorizationRequired)?;

        let client = Self::http_client()?;
        let visitor = self.visitor_id(&client, &cookie).await;
        let authuser = self
            .headers
            .get("x-goog-authuser")
            .cloned()
            .unwrap_or_else(|| "0".into());

        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let client_version = format!("1.{}.01.00", date_stamp_from_unix(now_secs));

        let mut body = serde_json::json!({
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
        if let (Some(body_obj), serde_json::Value::Object(extra_obj)) =
            (body.as_object_mut(), extra)
        {
            for (k, v) in extra_obj {
                body_obj.insert(k, v);
            }
        }

        let mut req = client
            .post(format!("{API_BASE}/{endpoint}?alt=json&key={API_KEY}"))
            .header("authorization", authorization)
            .header("cookie", cookie)
            .header("x-goog-authuser", authuser)
            .header("x-youtube-client-name", "67")
            .header("x-youtube-client-version", "1.20261025.12.00")
            .header("content-type", "application/json")
            .header("origin", ORIGIN)
            .header("referer", "https://music.youtube.com/")
            .header("user-agent", self.user_agent());
        if let Some(v) = visitor {
            req = req.header("x-goog-visitor-id", v);
        }

        let resp = req.json(&body).send().await.map_err(|e| {
            ProviderError::Transport(crate::error::TransportError::Reqwest(e))
        })?;

        if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(Duration::from_secs);
            return Err(ProviderError::RateLimited { retry_after });
        }
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED
            || resp.status() == reqwest::StatusCode::FORBIDDEN
        {
            return Err(ProviderError::AuthorizationRequired);
        }
        if !resp.status().is_success() {
            return Err(ProviderError::Unavailable);
        }
        // like/like может отвечать пустым телом: это успех, а не ошибка JSON.
        let text = resp.text().await.map_err(|e| {
            ProviderError::Transport(crate::error::TransportError::Reqwest(e))
        })?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(serde_json::json!({}));
        }
        serde_json::from_str(trimmed).map_err(|e| {
            ProviderError::Transport(crate::error::TransportError::InvalidBody(
                e.to_string(),
            ))
        })
    }

    /// Имя аккаунта из ответа account_menu (None = не авторизован).
    pub async fn account_name(&self) -> Result<Option<String>, ProviderError> {
        match self.headers.get("cookie") {
            Some(c) if !c.is_empty() => {}
            _ => return Ok(None),
        }
        let value = self
            .post_inner_tube("account/account_menu", serde_json::json!({}))
            .await?;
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
        cancel: CancellationToken,
    ) -> Result<FetchedSnapshot, ProviderError> {
        // Понравившиеся песни: browse плейлиста LM с пагинацией по continuation.
        let mut tracks: Vec<Track> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut continuation: Option<String> = None;

        for _page in 0..50 {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            let mut extra = serde_json::json!({"browseId": "VLLM"});
            if let Some(token) = &continuation {
                extra["continuation"] = serde_json::Value::String(token.clone());
            }
            let value = self.post_inner_tube("browse", extra).await?;
            let page_tracks = parse_list_items(&value);
            if page_tracks.is_empty() && !tracks.is_empty() {
                break;
            }
            let mut added = 0usize;
            for track in page_tracks {
                if seen.insert(track.key.remote_id.clone()) {
                    tracks.push(track);
                    added += 1;
                }
            }
            continuation = find_continuation_token(&value);
            if continuation.is_none() || added == 0 {
                break;
            }
            // Пауза между страницами, чтобы не ловить троттлинг.
            tokio::time::sleep(Duration::from_millis(400)).await;
        }

        let liked: Vec<TrackKey> = tracks.iter().map(|t| t.key.clone()).collect();
        Ok(FetchedSnapshot {
            provider: ProviderId::YoutubeMusic,
            tracks,
            liked,
            playlists: vec![],
            provider_revision: None,
        })
    }

    async fn apply_ops(
        &self,
        batch: &OperationBatch,
        _cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError> {
        let mut results: Vec<OperationOutcome> = Vec::new();

        for op in &batch.operations {
            match &op.kind {
                OperationKind::SetLiked { track, desired } => {
                    let endpoint = if *desired {
                        "like/like"
                    } else {
                        "like/removelike"
                    };
                    let extra = serde_json::json!({
                        "target": {"videoId": track.remote_id}
                    });
                    let status = match self.post_inner_tube(endpoint, extra).await {
                        Ok(_) => OperationStatus::Applied,
                        Err(ProviderError::AuthorizationRequired) => {
                            return Err(ProviderError::AuthorizationRequired)
                        }
                        Err(ProviderError::RateLimited { .. }) => {
                            return Err(ProviderError::RateLimited {
                                retry_after: None,
                            })
                        }
                        Err(_) => {
                            OperationStatus::Rejected(ProviderRejection::UnknownOutcome)
                        }
                    };
                    results.push(OperationOutcome {
                        operation_id: op.id.clone(),
                        status,
                    });
                }
                _ => return Err(ProviderError::Unsupported),
            }
        }

        Ok(BatchOutcome {
            results,
            resulting_revision: None,
        })
    }

    async fn search_tracks(
        &self,
        query: &TrackQuery,
        _cancel: CancellationToken,
    ) -> Result<Vec<TrackCandidate>, ProviderError> {
        let query_text = if query.artists.is_empty() {
            query.title.clone()
        } else {
            format!("{} - {}", query.artists.join(", "), query.title)
        };

        // Сначала поиск только песен, затем общий (фолбэк).
        for use_filter in [true, false] {
            let mut extra = serde_json::json!({"query": query_text});
            if use_filter {
                extra["params"] = serde_json::Value::String(SONGS_FILTER_PARAMS.to_owned());
            }
            let value = self.post_inner_tube("search", extra).await?;
            let tracks = parse_list_items(&value);
            if !tracks.is_empty() {
                return Ok(tracks
                    .into_iter()
                    .enumerate()
                    .take(10)
                    .map(|(idx, track)| TrackCandidate {
                        relevance: 1.0 - (idx as f32) * 0.01,
                        source: super::CandidateSource::Search,
                        track,
                    })
                    .collect());
            }
        }
        Ok(vec![])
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

    #[test]
    fn parses_search_response_items() {
        let v = serde_json::json!({
            "items": [
                {"musicResponsiveListItemRenderer": {
                    "flexColumns": [
                        {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Bones"}]}}},
                        {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                            {"text": "Imagine Dragons", "navigationEndpoint": {"browseEndpoint": {"browseId": "UC123"}}}
                        ]}}},
                        {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Mercury"}]}}}
                    ],
                    "fixedColumns": [
                        {"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:20"}]}}}
                    ],
                    "playlistItemData": {"videoId": "abcDEF12345"}
                }}
            ]
        });
        let tracks = parse_list_items(&v);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "Bones");
        assert_eq!(tracks[0].key.remote_id, "abcDEF12345");
        assert_eq!(tracks[0].artists[0].name, "Imagine Dragons");
        assert_eq!(tracks[0].duration_ms, Some(200_000));
    }
}
