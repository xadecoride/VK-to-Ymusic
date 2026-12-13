//! SyncEngine: оркестрация preview → confirm → apply → verify.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::config::EngineConfig;
use crate::domain::account::AccountKey;
use crate::domain::operation::{BatchOutcome, OperationBatch};
use crate::error::{ProviderError, SyncError};
use crate::matching::FuzzyMatcher;
use crate::provider::{MusicProvider, ProviderId};
use crate::snapshot::diff::{DiffDirection, DiffEngine, DiffOptions, SnapshotDiff};
use crate::snapshot::model::{AccountSnapshot, FetchedSnapshot, SnapshotId};
use crate::storage::SqliteStore;
use crate::transport::retry::RetryPolicy;

/// Направление синхронизации.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    VkToYoutube,
    YoutubeToVk,
    TwoWay,
}

#[derive(Debug, Clone)]
pub struct SyncRequest {
    pub direction: SyncDirection,
    pub preserve_remote_only: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub applied: usize,
    pub skipped_already_satisfied: usize,
    pub ambiguous: usize,
    pub not_found: usize,
    pub errors: usize,
}

/// План синхронизации - результат preview, показывается пользователю.
#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub diff: SnapshotDiff,
    pub source_snapshot_id: SnapshotId,
}

pub struct SyncEngine {
    providers: std::collections::HashMap<ProviderId, Arc<dyn MusicProvider>>,
    store: Arc<SqliteStore>,
    matcher: Arc<FuzzyMatcher>,
    retry: RetryPolicy,
    config: EngineConfig,
}

impl SyncEngine {
    pub fn new(
        providers: Vec<Arc<dyn MusicProvider>>,
        store: Arc<SqliteStore>,
        matcher: FuzzyMatcher,
        config: EngineConfig,
    ) -> Self {
        let map = providers
            .into_iter()
            .map(|p| (p.provider_id(), p))
            .collect();
        Self {
            providers: map,
            store,
            matcher: Arc::new(matcher),
            retry: config.retry.clone(),
            config,
        }
    }

    pub fn provider(&self, id: ProviderId) -> Result<Arc<dyn MusicProvider>, SyncError> {
        self.providers
            .get(&id)
            .cloned()
            .ok_or(SyncError::Provider(ProviderError::Unsupported))
    }

    /// Шаг 1: собрать слепки обоих провайдеров.
    pub async fn fetch_pair(
        &self,
        cancel: CancellationToken,
    ) -> Result<(FetchedSnapshot, FetchedSnapshot), SyncError> {
        let vk = self.provider(ProviderId::Vk)?;
        let ym = self.provider(ProviderId::YoutubeMusic)?;

        tokio::select! {
            _ = cancel.cancelled() => Err(SyncError::Cancelled),
            result = async {
                tokio::try_join!(
                    vk.fetch_snapshot(cancel.clone()),
                    ym.fetch_snapshot(cancel.clone()),
                )
            } => result.map_err(SyncError::from),
        }
    }

    /// Шаг 2: построить план (без применения).
    pub async fn preview(
        &self,
        request: &SyncRequest,
        source_snapshot: &AccountSnapshot,
        target: &FetchedSnapshot,
    ) -> SyncPlan {
        let engine = DiffEngine::new(
            DiffOptions {
                preserve_remote_only: request.preserve_remote_only,
            },
            DiffDirection::AlignTo,
        );
        let diff = engine.diff(source_snapshot, target);
        SyncPlan {
            diff,
            source_snapshot_id: source_snapshot.id,
        }
    }

    /// Шаг 3: применить план батчами через провайдер.
    pub async fn apply(
        &self,
        provider: ProviderId,
        plan: &SyncPlan,
        cancel: CancellationToken,
    ) -> Result<SyncReport, SyncError> {
        let provider = self.provider(provider)?;
        let batch_size = provider
            .capabilities()
            .max_batch_size
            .unwrap_or(50)
            .max(1);

        let mut report = SyncReport::default();
        for chunk in plan.diff.operations.chunks(batch_size) {
            cancel.check()?;
            let batch = OperationBatch {
                operations: chunk.to_vec(),
            };
            let outcome = self.apply_batch_with_retry(provider.as_ref(), &batch, cancel.clone()).await?;
            match outcome {
                BatchOutcome { results, .. } => {
                    for r in results {
                        match r.status {
                            crate::domain::operation::OperationStatus::Applied => report.applied += 1,
                            crate::domain::operation::OperationStatus::AlreadySatisfied => {
                                report.skipped_already_satisfied += 1
                            }
                            crate::domain::operation::OperationStatus::Rejected(_) => report.errors += 1,
                            crate::domain::operation::OperationStatus::Unknown => report.errors += 1,
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    async fn apply_batch_with_retry(
        &self,
        provider: &dyn MusicProvider,
        batch: &OperationBatch,
        cancel: CancellationToken,
    ) -> Result<BatchOutcome, SyncError> {
        let mut attempt = 0u32;
        loop {
            cancel.check()?;
            match provider.apply_ops(batch, cancel.clone()).await {
                Ok(oc) => return Ok(oc),
                Err(ProviderError::RateLimited { retry_after }) => {
                    attempt += 1;
                    if attempt >= self.retry.max_attempts {
                        return Err(SyncError::Provider(ProviderError::RateLimited { retry_after }));
                    }
                    let delay = retry_after
                        .unwrap_or_else(|| self.retry.backoff_with_jitter(attempt));
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(SyncError::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                Err(e) => return Err(SyncError::Provider(e)),
            }
        }
    }

    /// Получить последний слепок провайдера. `_account` - для будущих
    /// мультиаккаунтных сценариев.
    #[allow(dead_code)]
    pub async fn latest_snapshot(
        &self,
        provider: ProviderId,
        _account: &AccountKey,
    ) -> Result<Option<AccountSnapshot>, SyncError> {
        self.store.latest_snapshot(provider).await.map_err(SyncError::from)
    }
}

// ---- маленькие хелперы для каркаса -------------------------------

trait Cancellable {
    fn check(&self) -> Result<(), SyncError>;
}

impl Cancellable for CancellationToken {
    fn check(&self) -> Result<(), SyncError> {
        if self.is_cancelled() {
            Err(SyncError::Cancelled)
        } else {
            Ok(())
        }
    }
}
