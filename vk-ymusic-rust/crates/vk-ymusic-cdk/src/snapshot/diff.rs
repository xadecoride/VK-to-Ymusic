//! Детерминированный DiffEngine: текущее состояние vs последний слепок.

use std::collections::HashMap;

use crate::domain::account::AccountKey;
use crate::domain::operation::{OperationKind, OperationRisk, PlannedOperation};
use crate::domain::playlist::PlaylistKey;
use crate::domain::track::TrackKey;

use super::model::{AccountSnapshot, FetchedSnapshot};

/// Результат diff'а — план из операций (ещё не применён).
#[derive(Debug, Clone)]
pub struct SnapshotDiff {
    pub operations: Vec<PlannedOperation>,
    pub stats: DiffStats,
}

#[derive(Debug, Clone, Default)]
pub struct DiffStats {
    pub likes_added: usize,
    pub likes_removed: usize,
    pub playlists_created: usize,
    pub playlists_deleted: usize,
    pub tracks_added_to_playlists: usize,
    pub tracks_removed_from_playlists: usize,
}

/// Игнорировать (не удалять) треки, которые есть только в облаке, но
/// отсутствуют в базовом слепке, если включено `preserve_remote_only`.
#[derive(Debug, Clone)]
pub struct DiffOptions {
    pub preserve_remote_only: bool,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            preserve_remote_only: false,
        }
    }
}

/// Направление синхронизации.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffDirection {
    /// Приводим состояние провайдера A к состоянию B.
    AlignTo,
}

/// Аккаунт, к которому адресуются операции (целевой провайдер).
fn sync_account(base: &AccountSnapshot, target: &FetchedSnapshot) -> AccountKey {
    AccountKey {
        provider: target.provider,
        local_id: base.account_local_id,
    }
}

pub struct DiffEngine {
    options: DiffOptions,
    direction: DiffDirection,
}

impl DiffEngine {
    pub fn new(options: DiffOptions, direction: DiffDirection) -> Self {
        Self { options, direction }
    }

    /// Строит план приведения `target` (текущее облако) к `base`
    /// (желаемое состояние, обычно — прошлый слепок другого провайдера
    /// или версия для отката).
    pub fn diff(&self, base: &AccountSnapshot, target: &FetchedSnapshot) -> SnapshotDiff {
        let mut ops = Vec::new();
        let mut stats = DiffStats::default();
        let account = sync_account(base, target);

        // --- Лайки -------------------------------------------------------
        let base_liked: HashMap<&TrackKey, ()> = base.liked.iter().map(|k| (k, ())).collect();
        let target_liked: HashMap<&TrackKey, ()> = target.liked.iter().map(|k| (k, ())).collect();

        let mut next_id = 0u64;
        let mut make_id = || {
            next_id += 1;
            crate::domain::operation::OperationId(format!("diff-{next_id}"))
        };

        // Добавить в target то, что есть в base, но нет в target.
        for key in base.liked.iter() {
            if !target_liked.contains_key(&key) {
                ops.push(PlannedOperation {
                    id: make_id(),
                    account: account.clone(),
                    kind: OperationKind::SetLiked {
                        track: key.clone(),
                        desired: true,
                    },
                    precondition: None,
                    depends_on: vec![],
                    risk: OperationRisk::Additive,
                });
                stats.likes_added += 1;
            }
        }

        // Удалить из target то, чего нет в base (кроме preserve_remote_only).
        if !self.options.preserve_remote_only {
            for key in target.liked.iter() {
                if !base_liked.contains_key(&key) {
                    ops.push(PlannedOperation {
                        id: make_id(),
                        account: account.clone(),
                        kind: OperationKind::SetLiked {
                            track: key.clone(),
                            desired: false,
                        },
                        precondition: None,
                        depends_on: vec![],
                        risk: OperationRisk::Reversible,
                    });
                    stats.likes_removed += 1;
                }
            }
        }

        // --- Плейлисты ----------------------------------------------------
        let base_pl: HashMap<&PlaylistKey, &crate::domain::playlist::Playlist> =
            base.playlists.iter().map(|p| (&p.key, p)).collect();
        let target_pl: HashMap<&PlaylistKey, &crate::domain::playlist::Playlist> =
            target.playlists.iter().map(|p| (&p.key, p)).collect();

        for (key, base_pl) in base_pl.iter() {
            match target_pl.get(key) {
                None => {
                    // Создать плейлист целиком.
                    ops.push(PlannedOperation {
                        id: make_id(),
                        account: account.clone(),
                        kind: OperationKind::CreatePlaylist {
                            key: (*key).clone(),
                            title: base_pl.title.clone(),
                        },
                        precondition: None,
                        depends_on: vec![],
                        risk: OperationRisk::Additive,
                    });
                    stats.playlists_created += 1;

                    for entry in &base_pl.entries {
                        ops.push(PlannedOperation {
                            id: make_id(),
                            account: account.clone(),
                            kind: OperationKind::AddToPlaylist {
                                playlist: (*key).clone(),
                                track: entry.track.clone(),
                            },
                            precondition: None,
                            depends_on: vec![],
                            risk: OperationRisk::Additive,
                        });
                        stats.tracks_added_to_playlists += 1;
                    }
                }
                Some(target_pl) => {
                    // Добавить отсутствующие позиции в конец.
                    let have: HashMap<&TrackKey, ()> = target_pl
                        .entries
                        .iter()
                        .map(|e| (&e.track, ()))
                        .collect();
                    for entry in &base_pl.entries {
                        if !have.contains_key(&entry.track) {
                            ops.push(PlannedOperation {
                                id: make_id(),
                                account: account.clone(),
                                kind: OperationKind::AddToPlaylist {
                                    playlist: (*key).clone(),
                                    track: entry.track.clone(),
                                },
                                precondition: None,
                                depends_on: vec![],
                                risk: OperationRisk::Additive,
                            });
                            stats.tracks_added_to_playlists += 1;
                        }
                    }

                    // Удалить лишние экземпляры целевого плейлиста.
                    if !self.options.preserve_remote_only {
                        let base_occs: Vec<&crate::domain::playlist::OccurrenceId> =
                            base_pl.entries.iter().map(|e| &e.occurrence_id).collect();
                        for entry in &target_pl.entries {
                            if !base_occs.contains(&&entry.occurrence_id) {
                                ops.push(PlannedOperation {
                                    id: make_id(),
                                    account: account.clone(),
                                    kind: OperationKind::RemoveFromPlaylist {
                                        playlist: (*key).clone(),
                                        occurrence_id: entry.occurrence_id.0.clone(),
                                    },
                                    precondition: None,
                                    depends_on: vec![],
                                    risk: OperationRisk::Reversible,
                                });
                                stats.tracks_removed_from_playlists += 1;
                            }
                        }
                    }
                }
            }
        }

        // Удалить плейлисты, которых нет в base.
        if !self.options.preserve_remote_only {
            for key in target_pl.keys() {
                if !base_pl.contains_key(key) {
                    ops.push(PlannedOperation {
                        id: make_id(),
                        account: account.clone(),
                        kind: OperationKind::DeletePlaylist { key: (*key).clone() },
                        precondition: None,
                        depends_on: vec![],
                        risk: OperationRisk::Destructive,
                    });
                    stats.playlists_deleted += 1;
                }
            }
        }

        SnapshotDiff { operations: ops, stats }
    }
}
