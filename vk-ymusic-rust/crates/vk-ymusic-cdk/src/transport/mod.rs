//! Транспорт: HTTP, авторизация, планировщик запросов, retry/backoff.

pub mod auth;
pub mod curl;
pub mod http;
pub mod retry;
pub mod scheduler;

pub use auth::{AuthorizationBroker, AuthorizationFlow};
pub use http::HttpTransport;
pub use retry::RetryPolicy;
pub use scheduler::{ProviderLane, RequestScheduler};
