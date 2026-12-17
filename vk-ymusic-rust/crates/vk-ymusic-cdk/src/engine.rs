//! SyncEngine: оркестрация preview → confirm → apply → verify.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::config::EngineConfig;
use crate::domain::account::AccountKey;
use crate::domain::operation::{
    BatchOutcome, OperationBatch, OperationId, OperationKind, OperationRisk, PlannedOperation,
};
use crate::domain::track::TrackQuery;
use crate::error::{ProviderError, SyncError};
use crate::matching::score::MatchStage;
use crate::matching::FuzzyMatcher;
use crate::provider::{MusicProvider, ProviderId};
use crate::snapshot::diff::{DiffDirection, DiffEngine, DiffOptions, SnapshotDiff};
use crate::snapshot::model::{AccountSnapshot, FetchedSnapshot, LinkageEntry, SnapshotId};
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

/// Прогресс миграции для UI (VK -> YouTube).
#[derive(Debug, Clone, Serialize)]
pub struct SyncProgress {
    pub phase: String,
    pub completed: u64,
    pub total: u64,
    pub current: String,
    pub liked: u64,
    pub already_liked: u64,
    pub not_found: u64,
    pub ambiguous: u64,
    pub errors: u64,
}

/// Итоговый отчёт миграции VK -> YouTube Music.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MigrationReport {
    pub total: u64,
    pub liked: u64,
    pub already_liked: u64,
    pub not_found: u64,
    pub ambiguous: u64,
    pub errors: u64,
    pub not_found_tracks: Vec<String>,
    pub ambiguous_tracks: Vec<String>,
    pub snapshot_id: Option<String>,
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

    /// Доступ к хранилищу (для сборки движка в вызывающем коде).
    pub fn store_arc(&self) -> Arc<SqliteStore> {
        Arc::clone(&self.store)
    }

    /// Миграция VK -> YouTube Music:
    /// 1) читает медиатеку VK (добавленные + лайкнутые + плейлисты);
    /// 2) читает уже понравившиеся на YouTube, чтобы не дублировать;
    /// 3) по каждому треку ищет на YouTube, сравнивает нечётко,
    ///    уверенные совпадения лайкает батчами;
    /// 4) спорные и ненайденные только фиксирует в отчёте;
    /// 5) сохраняет слепок VK и таблицу связей в SQLite.
    pub async fn migrate_vk_to_youtube(
        &self,
        progress: tokio::sync::mpsc::Sender<SyncProgress>,
        cancel: CancellationToken,
    ) -> Result<MigrationReport, SyncError> {
        self.migrate_vk_to_youtube_limited(progress, cancel, None).await
    }

    /// Та же миграция с ограничением числа обрабатываемых треков (для тестов и отладки).
    pub async fn migrate_vk_to_youtube_limited(
        &self,
        progress: tokio::sync::mpsc::Sender<SyncProgress>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<MigrationReport, SyncError> {
        let vk = self.provider(ProviderId::Vk)?;
        let yt = self.provider(ProviderId::YoutubeMusic)?;

        let emit = |phase: &str,
                    completed: u64,
                    total: u64,
                    current: String,
                    report: &MigrationReport| {
            let _ = progress.try_send(SyncProgress {
                phase: phase.to_owned(),
                completed,
                total,
                current,
                liked: report.liked,
                already_liked: report.already_liked,
                not_found: report.not_found,
                ambiguous: report.ambiguous,
                errors: report.errors,
            });
        };

        let mut report = MigrationReport::default();

        emit("Читаю медиатеку VK...", 0, 0, String::new(), &report);
        let vk_snap = vk.fetch_snapshot(cancel.clone()).await.map_err(SyncError::from)?;
        report.total = match limit {
            Some(n) => (vk_snap.tracks.len().min(n)) as u64,
            None => vk_snap.tracks.len() as u64,
        };

        emit(
            "Читаю понравившиеся на YouTube...",
            0,
            report.total,
            String::new(),
            &report,
        );
        let yt_liked_ids: HashSet<String> = match yt.fetch_snapshot(cancel.clone()).await {
            Ok(snap) => snap.liked.iter().map(|k| k.remote_id.clone()).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "YouTube liked fetch failed, continuing with empty set");
                HashSet::new()
            }
        };

        let mut linkage: Vec<LinkageEntry> = Vec::new();
        let mut pending: Vec<PlannedOperation> = Vec::new();
        let mut pending_display: Vec<String> = Vec::new();

        for (idx, track) in vk_snap.tracks.iter().take(limit.unwrap_or(usize::MAX)).enumerate() {
            cancel.check()?;

            let artist_names: Vec<String> =
                track.artists.iter().map(|a| a.name.clone()).collect();
            let track_label = if artist_names.is_empty() {
                track.title.clone()
            } else {
                format!("{} - {}", artist_names.join(", "), track.title)
            };
            emit(
                "Ищу и лайкаю...",
                idx as u64,
                report.total,
                track_label.clone(),
                &report,
            );

            let query = TrackQuery {
                title: track.title.clone(),
                artists: artist_names.clone(),
                duration_ms: track.duration_ms,
                album: track.album.as_ref().map(|a| a.title.clone()),
            };

            // Поиск с одним повтором при троттлинге.
            let mut search_result = yt.search_tracks(&query, cancel.clone()).await;
            if let Err(ProviderError::RateLimited { retry_after }) = &search_result {
                let delay = retry_after.unwrap_or(Duration::from_secs(2));
                tokio::time::sleep(delay).await;
                search_result = yt.search_tracks(&query, cancel.clone()).await;
            }

            match search_result {
                Ok(candidates) if candidates.is_empty() => {
                    report.not_found += 1;
                    report.not_found_tracks.push(track_label.clone());
                }
                Ok(candidates) => {
                    // Лучший кандидат по нечёткому скору.
                    let mut best: Option<(crate::provider::TrackCandidate, crate::matching::score::MatchResult)> =
                        None;
                    for cand in candidates {
                        let result = self.matcher.match_track(&query, &cand.track);
                        let better = match &best {
                            None => true,
                            Some((_, current_best)) => result.score > current_best.score,
                        };
                        if better {
                            best = Some((cand, result));
                        }
                    }

                    match best {
                        Some((cand, matched)) => match matched.stage {
                            MatchStage::Exact
                            | MatchStage::TokenEquals
                            | MatchStage::HighSimilarity => {
                                linkage.push(LinkageEntry {
                                    from: track.key.clone(),
                                    to: cand.track.key.clone(),
                                    confidence: matched.score,
                                    created_at: time::OffsetDateTime::now_utc(),
                                });
                                if yt_liked_ids.contains(&cand.track.key.remote_id) {
                                    report.already_liked += 1;
                                } else {
                                    pending.push(PlannedOperation {
                                        id: OperationId(format!(
                                            "mig-{}-{}",
                                            idx, cand.track.key.remote_id
                                        )),
                                        account: yt.account().clone(),
                                        kind: OperationKind::SetLiked {
                                            track: cand.track.key.clone(),
                                            desired: true,
                                        },
                                        precondition: None,
                                        depends_on: vec![],
                                        risk: OperationRisk::Additive,
                                    });
                                    pending_display.push(track_label.clone());
                                }
                            }
                            MatchStage::Ambiguous => {
                                report.ambiguous += 1;
                                report.ambiguous_tracks.push(format!(
                                    "{} -> {} / {} (score {:.2})",
                                    track_label,
                                    cand.track
                                        .artists
                                        .iter()
                                        .map(|a| a.name.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                    cand.track.title,
                                    matched.score
                                ));
                            }
                            MatchStage::NoMatch => {
                                report.not_found += 1;
                                report.not_found_tracks.push(track_label.clone());
                            }
                        },
                        None => {
                            report.not_found += 1;
                            report.not_found_tracks.push(track_label.clone());
                        }
                    }
                }
                Err(ProviderError::AuthorizationRequired) => {
                    return Err(SyncError::Provider(ProviderError::AuthorizationRequired));
                }
                Err(e) => {
                    tracing::warn!(error = %e, track_name = track_label.as_str(), "YouTube search failed");
                    report.errors += 1;
                }
            }

            // Сброс батча лайков.
            if pending.len() >= 25 {
                let batch = OperationBatch {
                    operations: std::mem::take(&mut pending),
                };
                let displays = std::mem::take(&mut pending_display);
                self.flush_like_batch(yt.as_ref(), batch, &displays, &mut report, cancel.clone())
                    .await?;
            }

            // Случайная пауза между треками: бережём лимиты обоих сервисов.
            let pause_ms = rand::rng().random_range(400..=1200u64);
            tokio::time::sleep(Duration::from_millis(pause_ms)).await;
        }

        // Остаток батча.
        if !pending.is_empty() {
            let batch = OperationBatch {
                operations: std::mem::take(&mut pending),
            };
            let displays = std::mem::take(&mut pending_display);
            self.flush_like_batch(yt.as_ref(), batch, &displays, &mut report, cancel.clone())
                .await?;
        }

        // Сохраняем слепок VK со связями для следующих запусков и отката.
        let now = time::OffsetDateTime::now_utc();
        let seed = format!(
            "{:?}{:?}{}",
            ProviderId::Vk,
            now.unix_timestamp(),
            report.liked
        );
        let digest = blake3::hash(seed.as_bytes());
        let mut id_bytes = [0u8; 32];
        id_bytes.copy_from_slice(digest.as_bytes());
        let snapshot_id = SnapshotId(id_bytes);
        let snapshot_hex: String = id_bytes.iter().map(|b| format!("{b:02x}")).collect();

        let snapshot = AccountSnapshot {
            id: snapshot_id,
            provider: ProviderId::Vk,
            account_local_id: vk.account().local_id,
            created_at: now,
            schema_version: self.config.snapshot_version,
            tracks: vk_snap.tracks.clone(),
            liked: vk_snap.liked.clone(),
            playlists: vk_snap.playlists.clone(),
            linkage,
            provider_revision: None,
        };
        let saved_id = self.store.save_snapshot(snapshot).await.map_err(SyncError::from)?;
        let _ = saved_id;
        report.snapshot_id = Some(snapshot_hex);

        emit("Готово", report.total, report.total, String::new(), &report);
        Ok(report)
    }

    async fn flush_like_batch(
        &self,
        yt: &dyn MusicProvider,
        batch: OperationBatch,
        displays: &[String],
        report: &mut MigrationReport,
        cancel: CancellationToken,
    ) -> Result<(), SyncError> {
        let outcome = self.apply_batch_with_retry(yt, &batch, cancel).await?;
        let by_id: std::collections::HashMap<&str, &str> = batch
            .operations
            .iter()
            .zip(displays.iter())
            .map(|(op, track_label)| (op.id.0.as_str(), track_label.as_str()))
            .collect();
        for result in outcome.results {
            match result.status {
                crate::domain::operation::OperationStatus::Applied => report.liked += 1,
                crate::domain::operation::OperationStatus::AlreadySatisfied => {
                    report.already_liked += 1
                }
                crate::domain::operation::OperationStatus::Rejected(_)
                | crate::domain::operation::OperationStatus::Unknown => {
                    report.errors += 1;
                    if let Some(track_label) = by_id.get(result.operation_id.0.as_str()) {
                        report.not_found_tracks.push((*track_label).to_owned());
                    }
                }
            }
        }
        Ok(())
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
