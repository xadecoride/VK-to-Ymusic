//! # vk-ymusic-cdk
//!
//! Serverless клиентский SDK синхронизации медиатеки между ВКонтакте (VK
//! Music) и YouTube Музыкой. Вся бизнес-логика живёт здесь локально,
//! приложение-хост (Tauri/CLI/тесты) - только тонкая обёртка.
//!
//! Архитектура: **Hexagonal (Ports & Adapters) + Functional Core /
//! Imperative Shell**. CDK не знает о Tauri, WebView и жизненном цикле UI.
//! UI взаимодействует через команды/события и типизированный публичный API.

pub mod config;
pub mod domain;
pub mod engine;
pub mod error;
pub mod matching;
pub mod provider;
pub mod snapshot;
pub mod storage;
pub mod transport;

pub use engine::{MigrationReport, SyncEngine, SyncPlan, SyncProgress, SyncReport, SyncRequest};
pub use error::{ProviderError, SyncError, TransportError};

/// Версия схемы данных (слепков, журнала, ключей).
pub const SCHEMA_VERSION: u32 = 1;
