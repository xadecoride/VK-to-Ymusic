//! Авторизация: trait `AuthorizationBroker` + модель потока.

use async_trait::async_trait;

use crate::domain::account::{AccountKey, AuthState};

/// Ссылка на пользовательский поток авторизации.
#[derive(Debug, Clone)]
pub struct AuthorizationFlow {
    /// Например, WebView-окно, системный браузер или ручной импорт cookie.
    pub kind: FlowKind,
    /// Произвольный дескриптор потока (ид WebView, ожидание импорта...).
    pub handle: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowKind {
    WebView,
    SystemBrowser,
    ManualCookieImport,
}

/// Порт для управления авторизацией аккаунтов.
///
/// Реализации обязаны прятать чувствительные данные (cookie, токены) в
/// системное хранилище (Keyring/Keystore/Keychain/Credential Manager) и
/// никогда не отдавать их наружу.
#[async_trait]
pub trait AuthorizationBroker: Send + Sync {
    async fn status(&self, account: &AccountKey) -> Result<AuthState, crate::error::ProviderError>;

    async fn begin_authorization(
        &self,
        account: &AccountKey,
    ) -> Result<AuthorizationFlow, crate::error::ProviderError>;

    async fn sign_out(&self, account: &AccountKey) -> Result<(), crate::error::ProviderError>;

    /// Импорт cookie вручную (строка из браузера / Netscape-файл).
    async fn import_cookies(
        &self,
        account: &AccountKey,
        raw: secrecy::SecretString,
    ) -> Result<(), crate::error::ProviderError>;
}
