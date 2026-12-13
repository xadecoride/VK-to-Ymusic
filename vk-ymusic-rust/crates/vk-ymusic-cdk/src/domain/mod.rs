//! Доменные модели: аккаунты, треки, плейлисты, операции.

pub mod account;
pub mod operation;
pub mod playlist;
pub mod track;

pub use account::{AccountKey, AuthState, ProviderId, UserAction};
pub use operation::{OperationBatch, OperationId, OperationKind, OperationOutcome, OperationStatus};
pub use playlist::{OccurrenceId, Playlist, PlaylistEntry, PlaylistKey, PlaylistVisibility};
pub use track::{AlbumMetadata, ArtistCredit, ArtistRole, Track, TrackKey, TrackQuery, TrackVersion};
