//! История версий слепков и откат.

use std::collections::BTreeMap;

use crate::snapshot::diff::{DiffDirection, DiffEngine, DiffOptions};
use crate::snapshot::model::{AccountSnapshot, SnapshotId};
use crate::snapshot::FetchedSnapshot;

/// Простейшая хронология (для каркаса; полноценная — поверх SQLite).
#[derive(Debug, Default)]
pub struct SnapshotHistory {
    by_time: BTreeMap<time::OffsetDateTime, SnapshotId>,
}

impl SnapshotHistory {
    pub fn record(&mut self, snapshot: &AccountSnapshot) {
        self.by_time.insert(snapshot.created_at, snapshot.id);
    }

    pub fn latest_id(&self) -> Option<SnapshotId> {
        self.by_time.values().next_back().copied()
    }
}

/// Строит план отката: привести текущее облако к состоянию старого слепка.
pub fn rollback_plan(current: &FetchedSnapshot, target: &AccountSnapshot) -> crate::snapshot::diff::SnapshotDiff {
    let engine = DiffEngine::new(
        DiffOptions {
            preserve_remote_only: false,
        },
        DiffDirection::AlignTo,
    );
    engine.diff(target, current)
}
