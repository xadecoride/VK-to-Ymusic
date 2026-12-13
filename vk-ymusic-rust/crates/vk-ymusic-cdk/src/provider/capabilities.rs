//! Capability-модель: что конкретный провайдер реально умеет.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProviderId {
    Vk,
    YoutubeMusic,
}

impl ProviderId {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderId::Vk => "vk",
            ProviderId::YoutubeMusic => "youtube",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProviderCapabilities {
    pub read_likes: bool,
    pub write_likes: bool,
    pub read_playlists: bool,
    pub create_playlists: bool,
    pub edit_playlists: bool,
    pub delete_playlists: bool,
    pub reorder_tracks: bool,
    pub duplicate_tracks: bool,
    pub revision_preconditions: bool,
    pub idempotency_keys: bool,
    pub supports_search: bool,
    pub max_batch_size: Option<usize>,
}

impl Default for ProviderCapabilities {
    fn default() -> Self {
        Self {
            read_likes: false,
            write_likes: false,
            read_playlists: false,
            create_playlists: false,
            edit_playlists: false,
            delete_playlists: false,
            reorder_tracks: false,
            duplicate_tracks: false,
            revision_preconditions: false,
            idempotency_keys: false,
            supports_search: false,
            max_batch_size: Some(50),
        }
    }
}
