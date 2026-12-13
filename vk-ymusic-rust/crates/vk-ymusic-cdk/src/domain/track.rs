//! Треки и их метаданные.

use serde::{Deserialize, Serialize};

use crate::provider::ProviderId;

/// Ключ трека: провайдер + внешний идентификатор + пространство имён.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TrackKey {
    pub provider: ProviderId,
    pub remote_id: String,
    /// Область уникальности ID (например, аккаунт или плейлист).
    pub namespace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistCredit {
    pub name: String,
    pub provider_artist_id: Option<String>,
    pub role: ArtistRole,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArtistRole {
    Primary,
    Featured,
    Remixer,
    Other,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlbumMetadata {
    pub title: String,
    pub provider_album_id: Option<String>,
}

/// Семантическая версия записи. Критично не потерять при нормализации:
/// "Song (Live)" и "Song (Remix)" - разные записи.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrackVersion {
    Studio,
    Live,
    Acoustic,
    Instrumental,
    RadioEdit,
    Extended,
    Remix { remixer: Option<String> },
    Remastered { year: Option<u16> },
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub key: TrackKey,
    pub title: String,
    pub artists: Vec<ArtistCredit>,
    pub album: Option<AlbumMetadata>,
    pub duration_ms: Option<u32>,
    pub isrc: Option<String>,
    pub version: TrackVersion,
    pub explicit: Option<bool>,
    pub available: bool,
}

/// Запрос поиска трека.
#[derive(Debug, Clone)]
pub struct TrackQuery {
    pub title: String,
    pub artists: Vec<String>,
    pub duration_ms: Option<u32>,
    pub album: Option<String>,
}
