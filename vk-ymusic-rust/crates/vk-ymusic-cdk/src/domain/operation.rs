//! Операции синхронизации: желаемое состояние, идемпотентные ключи.

use serde::{Deserialize, Serialize};

use crate::domain::account::AccountKey;
use crate::domain::playlist::PlaylistKey;
use crate::domain::track::TrackKey;
use crate::provider::ProviderRejection;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OperationId(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum OperationKind {
    /// Желаемое состояние, а не toggle: повторный SetLiked(true) безвреден.
    SetLiked { track: TrackKey, desired: bool },

    CreatePlaylist { key: PlaylistKey, title: String },

    DeletePlaylist { key: PlaylistKey },

    AddToPlaylist { playlist: PlaylistKey, track: TrackKey },

    RemoveFromPlaylist { playlist: PlaylistKey, occurrence_id: String },

    ReorderPlaylist { playlist: PlaylistKey, order: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationRisk {
    Additive,
    Reversible,
    Destructive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedOperation {
    pub id: OperationId,
    pub account: AccountKey,
    pub kind: OperationKind,
    pub precondition: Option<String>,
    pub depends_on: Vec<OperationId>,
    pub risk: OperationRisk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperationBatch {
    pub operations: Vec<PlannedOperation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationStatus {
    Applied,
    AlreadySatisfied,
    Rejected(ProviderRejection),
    Unknown,
}

#[derive(Debug, Clone)]
pub struct OperationOutcome {
    pub operation_id: OperationId,
    pub status: OperationStatus,
}

#[derive(Debug, Clone)]
pub struct BatchOutcome {
    pub results: Vec<OperationOutcome>,
    pub resulting_revision: Option<String>,
}
