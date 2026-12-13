//! Аккаунты и состояние авторизации.

use serde::{Deserialize, Serialize};

pub use crate::provider::ProviderId;

/// Локальный идентификатор аккаунта у конкретного провайдера.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AccountKey {
    pub provider: ProviderId,
    pub local_id: uuid::Uuid,
}

/// Состояние авторизации провайдера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    Authorized,
    AuthorizationRequired,
    Expired,
    UserActionRequired { reason: UserAction },
    InsufficientPermissions,
    TemporarilyUnavailable,
}

/// Действие, которое пользователь должен выполнить вне CDK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserAction {
    Reauthorize,
    CompleteProviderVerification,
    GrantPermissions,
}
