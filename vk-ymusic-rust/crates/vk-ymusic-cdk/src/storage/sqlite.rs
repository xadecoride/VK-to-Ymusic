//! SQLite-актор: единственный writer, WAL, команды через mpsc.

use std::path::Path;

use rusqlite::Connection;
use tokio::sync::{mpsc, oneshot};

use crate::error::StorageError;
use crate::snapshot::model::AccountSnapshot;
use crate::snapshot::SnapshotId;

enum Command {
    SaveSnapshot {
        snapshot: Box<AccountSnapshot>,
        reply: oneshot::Sender<Result<SnapshotId, StorageError>>,
    },
    LoadSnapshot {
        id: SnapshotId,
        reply: oneshot::Sender<Result<Option<AccountSnapshot>, StorageError>>,
    },
    LatestSnapshot {
        provider: crate::provider::ProviderId,
        reply: oneshot::Sender<Result<Option<AccountSnapshot>, StorageError>>,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct SqliteStore {
    tx: mpsc::Sender<Command>,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        let conn = Connection::open(path)?;
        init_schema(&conn)?;

        let (tx, rx) = mpsc::channel(64);
        std::thread::spawn(move || worker(conn, rx));
        Ok(Self { tx })
    }

    pub async fn save_snapshot(&self, snapshot: AccountSnapshot) -> Result<SnapshotId, StorageError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::SaveSnapshot {
                snapshot: Box::new(snapshot),
                reply: tx,
            })
            .await
            .map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?;
        rx.await.map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?
    }

    pub async fn load_snapshot(&self, id: SnapshotId) -> Result<Option<AccountSnapshot>, StorageError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::LoadSnapshot { id, reply: tx })
            .await
            .map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?;
        rx.await.map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?
    }

    pub async fn latest_snapshot(
        &self,
        provider: crate::provider::ProviderId,
    ) -> Result<Option<AccountSnapshot>, StorageError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Command::LatestSnapshot { provider, reply: tx })
            .await
            .map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?;
        rx.await.map_err(|_| StorageError::Io(std::io::Error::other("store closed")))?
    }
}

fn init_schema(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = FULL;
        PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = 5000;

        CREATE TABLE IF NOT EXISTS snapshots (
            id BLOB PRIMARY KEY,
            provider TEXT NOT NULL,
            account_local_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            payload BLOB NOT NULL,
            schema_version INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_snapshots_provider_created
            ON snapshots(provider, created_at DESC);
        "#,
    )
    .map_err(StorageError::from)
}

#[allow(dead_code)]
fn _unused(_m: std::collections::HashMap<u8, u8>) {}

fn worker(conn: Connection, mut rx: mpsc::Receiver<Command>) {
    while let Some(cmd) = rx.blocking_recv() {
        match cmd {
            Command::SaveSnapshot { snapshot, reply } => {
                let result = (|| -> Result<SnapshotId, StorageError> {
                    let id = snapshot.id;
                    let payload = serde_json::to_vec(&*snapshot)
                        .map_err(|e| StorageError::Corrupt(e.to_string()))?;
                    conn.execute(
                        "INSERT INTO snapshots (id, provider, account_local_id, created_at, payload, schema_version)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        rusqlite::params![
                            id.0.as_slice(),
                            snapshot.provider.as_str(),
                            snapshot.account_local_id.to_string(),
                            snapshot.created_at.to_string(),
                            payload,
                            snapshot.schema_version,
                        ],
                    )?;
                    Ok(id)
                })();
                let _ = reply.send(result);
            }
            Command::LoadSnapshot { id, reply } => {
                let result = (|| -> Result<Option<AccountSnapshot>, StorageError> {
                    let mut stmt = conn.prepare(
                        "SELECT payload FROM snapshots WHERE id = ?1",
                    )?;
                    let mut rows = stmt.query(rusqlite::params![id.0.as_slice()])?;
                    let Some(row) = rows.next()? else {
                        return Ok(None);
                    };
                    let payload: Vec<u8> = row.get(0)?;
                    let snapshot: AccountSnapshot = serde_json::from_slice(&payload)
                        .map_err(|e| StorageError::Corrupt(e.to_string()))?;
                    Ok(Some(snapshot))
                })();
                let _ = reply.send(result);
            }
            Command::LatestSnapshot { provider, reply } => {
                let result = (|| -> Result<Option<AccountSnapshot>, StorageError> {
                    let mut stmt = conn.prepare(
                        "SELECT payload FROM snapshots
                         WHERE provider = ?1
                         ORDER BY created_at DESC
                         LIMIT 1",
                    )?;
                    let mut rows = stmt.query(rusqlite::params![provider.as_str()])?;
                    let Some(row) = rows.next()? else {
                        return Ok(None);
                    };
                    let payload: Vec<u8> = row.get(0)?;
                    let snapshot: AccountSnapshot = serde_json::from_slice(&payload)
                        .map_err(|e| StorageError::Corrupt(e.to_string()))?;
                    Ok(Some(snapshot))
                })();
                let _ = reply.send(result);
            }
            Command::Shutdown => break,
        }
    }

    let _ = conn.close();
}
