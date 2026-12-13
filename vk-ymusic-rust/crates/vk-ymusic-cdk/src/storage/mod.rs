//! Хранилище: SQLite (actor, single writer) + secure storage.

pub mod sqlite;

pub use sqlite::SqliteStore;
