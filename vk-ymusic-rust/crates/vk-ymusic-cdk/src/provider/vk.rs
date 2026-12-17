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
//! Чтение медиатеки: `audio.get` + `likes.getList(type=audio)` +
//! `audio.getPlaylists` / `audio.getPlaylistById`, разделы независимы:
//! отказ одного не останавливает остальные.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::{MusicProvider, ProviderCapabilities, ProviderId};
use crate::domain::account::{AccountKey, AuthState};
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::domain::playlist::{OccurrenceId, Playlist, PlaylistEntry, PlaylistKey, PlaylistVisibility};
use crate::domain::track::{AlbumMetadata, ArtistCredit, ArtistRole, Track, TrackKey, TrackQuery, TrackVersion};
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

/// Достаёт user_id из ответа web_token эндпоинта.
pub fn parse_web_token_user_id(value: &serde_json::Value) -> Option<String> {
    let user_id = value.pointer("/data/user_id")?;
    match user_id {
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn vk_error_code(value: &serde_json::Value) -> Option<i64> {
    value.pointer("/error/error_code").and_then(|v| v.as_i64())
}

/// Первый массив по ключу при рекурсивном обходе.
fn find_array(value: &serde_json::Value, key: &str) -> Option<Vec<serde_json::Value>> {
    match value {
        serde_json::Value::Object(map) => {
            if let Some(serde_json::Value::Array(items)) = map.get(key) {
                return Some(items.clone());
            }
            for child in map.values() {
                if let Some(found) = find_array(child, key) {
                    return Some(found);
                }
            }
            None
        }
        serde_json::Value::Array(items) => {
            items.iter().find_map(|item| find_array(item, key))
        }
        _ => None,
    }
}

fn items_array(value: &serde_json::Value) -> Vec<serde_json::Value> {
    value
        .pointer("/response/items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// Строит Track из элемента ответа VK API.
pub fn track_from_vk_item(item: &serde_json::Value) -> Option<Track> {
    let title = item.get("title").and_then(|v| v.as_str())?.trim().to_owned();
    if title.is_empty() {
        return None;
    }
    let artist = item
        .get("artist")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();
    let id = item.get("id")?.to_string();
    let owner_id = item
        .get("owner_id")
        .map(|v| v.to_string())
        .unwrap_or_default();
    let remote_id = if owner_id.is_empty() || owner_id == "null" {
        id
    } else {
        format!("{owner_id}_{id}")
    };
    let duration_ms = item
        .get("duration")
        .and_then(|v| v.as_u64())
        .map(|s| (s * 1000) as u32);
    let album = item
        .pointer("/album/title")
        .and_then(|v| v.as_str())
        .map(|t| AlbumMetadata {
            title: t.to_owned(),
            provider_album_id: None,
        });
    // id и owner_id в JSON_value.to_string() для чисел дают само число,
    // для строк - с кавычками; нормализуем через as_i64/as_str.
    let remote_id = normalize_remote_id(item, remote_id);

    Some(Track {
        key: TrackKey {
            provider: ProviderId::Vk,
            remote_id,
            namespace: None,
        },
        title,
        artists: if artist.is_empty() {
            vec![]
        } else {
            vec![ArtistCredit {
                name: artist,
                provider_artist_id: None,
                role: ArtistRole::Primary,
            }]
        },
        album,
        duration_ms,
        isrc: None,
        version: TrackVersion::Studio,
        explicit: None,
        available: true,
    })
}

fn normalize_remote_id(item: &serde_json::Value, fallback: String) -> String {
    let id_num = item.get("id").and_then(|v| v.as_i64());
    let owner_num = item.get("owner_id").and_then(|v| v.as_i64());
    match (owner_num, id_num) {
        (Some(owner), Some(id)) => format!("{owner}_{id}"),
        (_, Some(id)) => id.to_string(),
        _ => fallback.trim_matches('"').to_owned(),
    }
}

pub struct VkProvider {
    account: AccountKey,
    capabilities: ProviderCapabilities,
    cookie_header: String,
    cached_token: Mutex<Option<String>>,
    user_id: Mutex<Option<String>>,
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
            user_id: Mutex::new(None),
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
        if let Some(uid) = parse_web_token_user_id(&value) {
            if let Ok(mut guard) = self.user_id.lock() {
                *guard = Some(uid);
            }
        }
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

    fn current_user_id(&self) -> Option<String> {
        self.user_id.lock().ok().and_then(|g| g.clone())
    }

    /// Вызов метода web.api.vk.ru; при error_code 5 токен минтится заново и вызов повторяется один раз.
    async fn call_method(
        &self,
        method: &str,
        form: &[(&str, String)],
    ) -> Result<serde_json::Value, ProviderError> {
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
            let client = Self::http_client()?;
            let mut body: Vec<(&str, String)> = form.to_vec();
            body.push(("access_token", token));
            body.push(("v", WEB_API_VERSION.to_owned()));
            let resp = client
                .post(format!(
                    "{WEB_API}/{method}?v={WEB_API_VERSION}&client_id={WEB_CLIENT_ID}"
                ))
                .header("content-type", "application/x-www-form-urlencoded")
                .form(&body)
                .send()
                .await
                .map_err(|e| {
                    ProviderError::Transport(crate::error::TransportError::Reqwest(e))
                })?;
            if !resp.status().is_success() {
                return Err(ProviderError::Unavailable);
            }
            let value: serde_json::Value = resp.json().await.map_err(|e| {
                ProviderError::Transport(crate::error::TransportError::Reqwest(e))
            })?;
            match vk_error_code(&value) {
                None => return Ok(value),
                Some(5) if attempt == 0 => continue,
                Some(5) => return Err(ProviderError::AuthorizationRequired),
                Some(_) => return Err(ProviderError::Unavailable),
            }
        }
        Err(ProviderError::AuthorizationRequired)
    }

    /// Имя профиля текущего аккаунта.
    pub async fn profile_name(&self) -> Result<Option<String>, ProviderError> {
        if self.cookie_header.is_empty() {
            return Ok(None);
        }
        let value = self
            .call_method("users.get", &[("fields", "photo_50".to_owned())])
            .await?;
        let first = value
            .pointer("/response/0/first_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let last = value
            .pointer("/response/0/last_name")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if let Some(uid) = value
            .pointer("/response/0/id")
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
        {
            if let Ok(mut guard) = self.user_id.lock() {
                *guard = Some(uid);
            }
        }
        let name = format!("{} {}", first.trim(), last.trim()).trim().to_owned();
        Ok(Some(name))
    }

    async fn paginate_items(
        &self,
        method: &str,
        extra: &[(&str, String)],
        page_size: u32,
    ) -> Result<Vec<serde_json::Value>, ProviderError> {
        // VK иногда отдаёт страницу короче запрошенной (99 вместо 100),
        // поэтому идём по общему счётчику count из ответа, а не по длине
        // страницы. Защита от зацикливания: страница без новых элементов.
        let mut all: Vec<serde_json::Value> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut offset = 0u32;
        loop {
            let mut form: Vec<(&str, String)> = extra.to_vec();
            form.push(("count", page_size.to_string()));
            form.push(("offset", offset.to_string()));
            let value = self.call_method(method, &form).await?;
            let total = value
                .pointer("/response/count")
                .and_then(|v| v.as_u64());
            let items = items_array(&value);
            if items.is_empty() {
                break;
            }
            let mut added = 0usize;
            for item in items {
                let key = serde_json::to_string(&item).unwrap_or_default();
                if seen.insert(key) {
                    all.push(item);
                    added += 1;
                }
            }
            offset += page_size;
            if added == 0 {
                break;
            }
            if let Some(total) = total {
                if (offset as u64) >= total {
                    break;
                }
            }
            if all.len() >= 100_000 {
                break;
            }
        }
        Ok(all)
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
        cancel: CancellationToken,
    ) -> Result<FetchedSnapshot, ProviderError> {
        if self.cookie_header.is_empty() {
            return Err(ProviderError::AuthorizationRequired);
        }

        let mut tracks: Vec<Track> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut liked: Vec<TrackKey> = Vec::new();
        let mut liked_seen: HashSet<String> = HashSet::new();

        fn push_track(
            track: Track,
            tracks: &mut Vec<Track>,
            seen: &mut HashSet<String>,
            mark_liked: bool,
            liked: &mut Vec<TrackKey>,
            liked_seen: &mut HashSet<String>,
        ) {
            let key = track.key.clone();
            if seen.insert(track.key.remote_id.clone()) {
                tracks.push(track);
            }
            if mark_liked && liked_seen.insert(key.remote_id.clone()) {
                liked.push(key);
            }
        }

        // 1) Добавленные аудиозаписи (страницами по 1000).
        match self.paginate_items("audio.get", &[], 1000).await {
            Ok(items) => {
                for item in &items {
                    if cancel.is_cancelled() {
                        return Err(ProviderError::Cancelled);
                    }
                    if let Some(track) = track_from_vk_item(item) {
                        push_track(track, &mut tracks, &mut seen, true, &mut liked, &mut liked_seen);
                    }
                }
                tracing::info!(count = items.len(), "VK audio.get loaded");
            }
            Err(e) => {
                tracing::warn!(error = %e, "VK audio.get failed, continuing");
                if tracks.is_empty() {
                    return Err(e);
                }
            }
        }

        // 2) Лайкнутые (Избранное).
        match self
            .paginate_items("likes.getList", &[("type", "audio".to_owned()), ("extended", "1".to_owned())], 100)
            .await
        {
            Ok(items) => {
                let mut id_only: Vec<serde_json::Value> = Vec::new();
                for item in &items {
                    if item.get("title").is_some() {
                        if let Some(track) = track_from_vk_item(item) {
                            push_track(track, &mut tracks, &mut seen, true, &mut liked, &mut liked_seen);
                        }
                    } else {
                        id_only.push(item.clone());
                    }
                }
                if !id_only.is_empty() {
                    let owner = self.current_user_id().unwrap_or_default();
                    for chunk in id_only.chunks(100) {
                        let audios: Vec<String> = chunk
                            .iter()
                            .filter_map(|v| {
                                let id = v.as_i64().map(|n| n.to_string()).or_else(|| {
                                    v.as_str().map(str::to_owned)
                                })?;
                                Some(if owner.is_empty() {
                                    id
                                } else {
                                    format!("{owner}_{id}")
                                })
                            })
                            .collect();
                        if audios.is_empty() {
                            continue;
                        }
                        if let Ok(value) = self
                            .call_method("audio.getById", &[("audios", audios.join(","))])
                            .await
                        {
                            if let Some(arr) = value.pointer("/response").and_then(|v| v.as_array()) {
                                for item in arr {
                                    if let Some(track) = track_from_vk_item(item) {
                                        push_track(track, &mut tracks, &mut seen, true, &mut liked, &mut liked_seen);
                                    }
                                }
                            }
                        }
                    }
                }
                tracing::info!(count = items.len(), "VK likes loaded");
            }
            Err(e) => tracing::warn!(error = %e, "VK likes.getList failed, continuing"),
        }

        // 3) Плейлисты (owner_id обязателен).
        let mut playlists: Vec<Playlist> = Vec::new();
        if self.current_user_id().is_none() {
            let _ = self.profile_name().await;
        }
        let playlist_extra: Vec<(&str, String)> = match self.current_user_id() {
            Some(uid) => vec![("owner_id", uid)],
            None => vec![],
        };
        match self.paginate_items("audio.getPlaylists", &playlist_extra, 50).await {
            Ok(items) => {
                for pl in &items {
                    let pl_id = pl
                        .get("id")
                        .and_then(|v| v.as_i64())
                        .map(|n| n.to_string())
                        .unwrap_or_default();
                    let owner_id = pl
                        .get("owner_id")
                        .and_then(|v| v.as_i64())
                        .map(|n| n.to_string())
                        .unwrap_or_default();
                    let title = pl
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Без названия")
                        .to_owned();
                    if pl_id.is_empty() {
                        continue;
                    }
                    let mut entries: Vec<PlaylistEntry> = Vec::new();
                    let mut offset = 0u32;
                    loop {
                        if cancel.is_cancelled() {
                            return Err(ProviderError::Cancelled);
                        }
                        let form = [
                            ("owner_id", owner_id.clone()),
                            ("playlist_id", pl_id.clone()),
                            ("count", "100".to_owned()),
                            ("offset", offset.to_string()),
                        ];
                        let value = match self.call_method("audio.getPlaylistById", &form).await {
                            Ok(v) => v,
                            Err(e) => {
                                tracing::warn!(error = %e, playlist = %title, "VK playlist skipped");
                                break;
                            }
                        };
                        let total_pl = value
                            .pointer("/response/count")
                            .and_then(|v| v.as_u64())
                            .or_else(|| {
                                pl.get("count")
                                    .and_then(|v| v.as_u64())
                            });
                        let audios = find_array(&value, "audios").unwrap_or_default();
                        if audios.is_empty() {
                            break;
                        }
                        let before = entries.len();
                        for (idx, item) in audios.iter().enumerate() {
                            if let Some(track) = track_from_vk_item(item) {
                                let occurrence_id = format!(
                                    "{}-{}-{}",
                                    pl_id,
                                    offset as usize + idx,
                                    track.key.remote_id
                                );
                                push_track(track.clone(), &mut tracks, &mut seen, false, &mut liked, &mut liked_seen);
                                entries.push(PlaylistEntry {
                                    occurrence_id: OccurrenceId(occurrence_id),
                                    track: track.key.clone(),
                                    added_at: None,
                                });
                            }
                        }
                        offset += 100;
                        // Страница не дала новых позиций: дальше крутить смысла нет.
                        if entries.len() == before {
                            break;
                        }
                        if let Some(total_pl) = total_pl {
                            if (offset as u64) >= total_pl {
                                break;
                            }
                        }
                    }
                    playlists.push(Playlist {
                        key: PlaylistKey {
                            provider: ProviderId::Vk,
                            remote_id: pl_id,
                        },
                        revision: None,
                        title,
                        description: None,
                        entries,
                        visibility: PlaylistVisibility::Unknown,
                    });
                }
                tracing::info!(count = playlists.len(), "VK playlists loaded");
            }
            Err(e) => tracing::warn!(error = %e, "VK audio.getPlaylists failed, continuing"),
        }

        if tracks.is_empty() {
            return Err(ProviderError::Unavailable);
        }

        Ok(FetchedSnapshot {
            provider: ProviderId::Vk,
            tracks,
            liked,
            playlists,
            provider_revision: None,
        })
    }

    async fn apply_ops(
        &self,
        _batch: &OperationBatch,
        _cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError> {
        // Записи в VK из этого приложения пока не выполняются (миграция идёт в YouTube).
        Err(ProviderError::Unsupported)
    }

    async fn search_tracks(
        &self,
        _query: &TrackQuery,
        _cancel: CancellationToken,
    ) -> Result<Vec<super::TrackCandidate>, ProviderError> {
        Err(ProviderError::Unsupported)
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
        assert_eq!(parse_web_token_user_id(&ok).as_deref(), Some("7"));

        let dead = json!({"type": "error", "error": {"error_code": 5}});
        assert_eq!(parse_web_token_response(&dead), None);
    }

    #[test]
    fn parses_vk_track_item() {
        let item = json!({"id": 42, "owner_id": -100, "artist": "Imagine Dragons", "title": "Bones", "duration": 200});
        let track = track_from_vk_item(&item).expect("track");
        assert_eq!(track.key.remote_id, "-100_42");
        assert_eq!(track.duration_ms, Some(200_000));
        assert_eq!(track.artists[0].name, "Imagine Dragons");
    }
}
