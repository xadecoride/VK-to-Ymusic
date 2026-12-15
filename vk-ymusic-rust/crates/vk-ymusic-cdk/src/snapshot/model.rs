//! Неизменяемое представление состояния аккаунта на момент времени.

use serde::{Deserialize, Serialize};

use crate::domain::playlist::Playlist;
use crate::domain::track::{Track, TrackKey};
use crate::provider::ProviderId;

/// Содержимое слепка (32 байта BLAKE3/Hash).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SnapshotId(pub [u8; 32]);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub id: SnapshotId,
    pub provider: ProviderId,
    pub account_local_id: uuid::Uuid,
    pub created_at: time::OffsetDateTime,
    pub schema_version: u32,

    /// Метаданные всех известных треков (для матчинга без повторных запросов).
    #[serde(default)]
    pub tracks: Vec<Track>,

    /// Лайкнутые треки (множество).
    pub liked: Vec<TrackKey>,

    /// Плейлисты с порядком и экземплярами.
    pub playlists: Vec<Playlist>,

    /// Таблица связей: трек одного провайдера <-> трек другого.
    pub linkage: Vec<LinkageEntry>,

    /// Сырая ревизия со стороны провайдера (если есть).
    pub provider_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkageEntry {
    pub from: TrackKey,
    pub to: TrackKey,
    pub confidence: f32,
    pub created_at: time::OffsetDateTime,
}

/// Слепок, только что полученный от провайдера (ещё не подписан).
#[derive(Debug, Clone)]
pub struct FetchedSnapshot {
    pub provider: ProviderId,
    /// Метаданные всех полученных треков.
    pub tracks: Vec<Track>,
    pub liked: Vec<TrackKey>,
    pub playlists: Vec<Playlist>,
    pub provider_revision: Option<String>,
}
