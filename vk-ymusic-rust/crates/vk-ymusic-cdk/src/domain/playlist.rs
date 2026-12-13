//! Плейлисты с сохранением порядка и экземпляров (occurrences).

use serde::{Deserialize, Serialize};

use crate::domain::track::TrackKey;
use crate::provider::ProviderId;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PlaylistKey {
    pub provider: ProviderId,
    pub remote_id: String,
}

/// Уникальный локальный идентификатор экземпляра трека в плейлисте.
/// Нужен, чтобы различать повторения одного трека.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OccurrenceId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistVisibility {
    Public,
    Private,
    Unlisted,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub occurrence_id: OccurrenceId,
    pub track: TrackKey,
    pub added_at: Option<time::OffsetDateTime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub key: PlaylistKey,
    pub revision: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub entries: Vec<PlaylistEntry>,
    pub visibility: PlaylistVisibility,
}
