//! Слепки: модель, движок diff, история версий, откат.

pub mod diff;
pub mod history;
pub mod model;

pub use diff::{DiffEngine, SnapshotDiff};
pub use history::{rollback_plan, SnapshotHistory};
pub use model::{AccountSnapshot, FetchedSnapshot, SnapshotId};
