//! SyncEngine: оркестрация preview → confirm → apply → verify
//! и подробная миграция VK -> YouTube Music.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rand::Rng;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::config::EngineConfig;
use crate::domain::account::AccountKey;
use crate::domain::operation::{
    BatchOutcome, OperationBatch, OperationId, OperationKind, OperationRisk, OperationStatus,
    PlannedOperation,
};
use crate::domain::track::{Track, TrackQuery};
use crate::error::{ProviderError, SyncError};
use crate::matching::normalize::normalize_string;
use crate::matching::score::{MatchResult, MatchStage};
use crate::matching::FuzzyMatcher;
use crate::provider::{MusicProvider, ProviderId, TrackCandidate};
use crate::snapshot::diff::{DiffDirection, DiffEngine, DiffOptions, SnapshotDiff};
use crate::snapshot::model::{AccountSnapshot, FetchedSnapshot, LinkageEntry, SnapshotId};
use crate::storage::SqliteStore;
use crate::transport::retry::RetryPolicy;

/// Сколько треков искать параллельно.
const SEARCH_CONCURRENCY: usize = 6;
/// Как часто сохранять промежуточный слепок со связями.
const CHECKPOINT_EVERY: u64 = 100;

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

/// Итог обработки одного трека VK.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackOutcome {
    Liked,
    AlreadyLiked,
    NotFound,
    Ambiguous,
    Error,
}

/// Подробная запись по одному треку для UI и отчёта.
#[derive(Debug, Clone, Serialize)]
pub struct TrackResult {
    pub index: u64,
    pub vk_id: String,
    pub source_title: String,
    pub source_artists: Vec<String>,
    pub source_duration_ms: Option<u32>,
    pub outcome: TrackOutcome,
    pub matched_title: Option<String>,
    pub matched_artists: Vec<String>,
    pub matched_video_id: Option<String>,
    pub matched_url: Option<String>,
    pub matched_duration_ms: Option<u32>,
    pub score: Option<f32>,
    pub match_kind: Option<String>,
    pub is_variant: bool,
    pub matched_variant: Option<String>,
    pub matched_album: Option<String>,
    pub queries_tried: Vec<String>,
    pub note: Option<String>,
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
    pub variant_matched: u64,
    pub not_found: u64,
    pub ambiguous: u64,
    pub errors: u64,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_result: Option<TrackResult>,
}

/// Итоговый отчёт миграции VK -> YouTube Music.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MigrationReport {
    pub total: u64,
    pub liked: u64,
    pub already_liked: u64,
    pub variant_matched: u64,
    pub not_found: u64,
    pub ambiguous: u64,
    pub errors: u64,
    pub results: Vec<TrackResult>,
    pub snapshot_id: Option<String>,
    pub elapsed_ms: u64,
}

/// План синхронизации - результат preview, показывается пользователю.
#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub diff: SnapshotDiff,
    pub source_snapshot_id: SnapshotId,
}

pub struct SyncEngine {
    providers: HashMap<ProviderId, Arc<dyn MusicProvider>>,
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
            let outcome = self
                .apply_batch_with_retry(provider.as_ref(), &batch, cancel.clone())
                .await?;
            match outcome {
                BatchOutcome { results, .. } => {
                    for r in results {
                        match r.status {
                            OperationStatus::Applied => report.applied += 1,
                            OperationStatus::AlreadySatisfied => {
                                report.skipped_already_satisfied += 1
                            }
                            OperationStatus::Rejected(_) => report.errors += 1,
                            OperationStatus::Unknown => report.errors += 1,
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
        // Лайки идемпотентны, поэтому повторяем всю пачку при сетевых сбоях
        // и лимитах: иначе временный обрыв превращается в потерянный лайк.
        let max_attempts = self.retry.max_attempts.clamp(1, 5);
        let mut attempt = 0u32;
        loop {
            cancel.check()?;
            match provider.apply_ops(batch, cancel.clone()).await {
                Ok(oc) => return Ok(oc),
                Err(ProviderError::RateLimited { retry_after }) => {
                    attempt += 1;
                    if attempt >= max_attempts {
                        return Err(SyncError::Provider(ProviderError::RateLimited {
                            retry_after,
                        }));
                    }
                    let delay = retry_after
                        .unwrap_or_else(|| self.retry.backoff_with_jitter(attempt));
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(SyncError::Cancelled),
                        _ = tokio::time::sleep(delay) => {}
                    }
                }
                Err(ProviderError::Timeout)
                | Err(ProviderError::Unavailable)
                | Err(ProviderError::Transport(_)) => {
                    attempt += 1;
                    if attempt >= max_attempts {
                        return Err(SyncError::Provider(ProviderError::Unavailable));
                    }
                    let delay = self
                        .retry
                        .backoff_with_jitter(attempt)
                        .min(Duration::from_secs(4));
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

    /// Миграция VK -> YouTube Music с подробным результатом по каждому треку.
    pub async fn migrate_vk_to_youtube(
        &self,
        progress: tokio::sync::mpsc::Sender<SyncProgress>,
        cancel: CancellationToken,
    ) -> Result<MigrationReport, SyncError> {
        self.migrate_vk_to_youtube_limited(progress, cancel, None)
            .await
    }

    /// Та же миграция с ограничением числа обрабатываемых треков.
    pub async fn migrate_vk_to_youtube_limited(
        &self,
        progress: tokio::sync::mpsc::Sender<SyncProgress>,
        cancel: CancellationToken,
        limit: Option<usize>,
    ) -> Result<MigrationReport, SyncError> {
        let started = Instant::now();
        let vk = self.provider(ProviderId::Vk)?;
        let yt = self.provider(ProviderId::YoutubeMusic)?;

        let mut report = MigrationReport::default();

        publish(
            &progress,
            "Читаю медиатеку VK",
            &report,
            0,
            0,
            String::new(),
            None,
            started,
        )
        .await;

        let vk_snap = vk.fetch_snapshot(cancel.clone()).await.map_err(SyncError::from)?;
        let target_tracks: Vec<Track> = vk_snap
            .tracks
            .iter()
            .take(limit.unwrap_or(usize::MAX))
            .cloned()
            .collect();
        report.total = target_tracks.len() as u64;

        publish(
            &progress,
            "Читаю понравившиеся YouTube",
            &report,
            0,
            report.total,
            String::new(),
            None,
            started,
        )
        .await;

        let yt_snap = match yt.fetch_snapshot(cancel.clone()).await {
            Ok(snap) => Some(snap),
            Err(ProviderError::AuthorizationRequired) => {
                return Err(SyncError::Provider(ProviderError::AuthorizationRequired))
            }
            Err(ProviderError::Cancelled) => return Err(SyncError::Cancelled),
            Err(e) => {
                tracing::warn!(error = %e, "YouTube liked fetch failed, continuing");
                None
            }
        };
        let yt_liked_ids: HashSet<String> = yt_snap
            .as_ref()
            .map(|s| s.liked.iter().map(|k| k.remote_id.clone()).collect())
            .unwrap_or_default();
        let yt_tracks_by_id: HashMap<String, Track> = yt_snap
            .as_ref()
            .map(|s| {
                s.tracks
                    .iter()
                    .map(|t| (t.key.remote_id.clone(), t.clone()))
                    .collect()
            })
            .unwrap_or_default();

        // Связи прошлых запусков: уже сматченные и лайкнутые треки
        // пропускаем без повторного поиска.
        let previous = self
            .store
            .latest_snapshot(ProviderId::Vk)
            .await
            .ok()
            .flatten();
        let mut previous_links: HashMap<String, String> = HashMap::new();
        let mut linkage_map: HashMap<String, LinkageEntry> = HashMap::new();
        if let Some(prev) = previous {
            for link in &prev.linkage {
                previous_links.insert(link.from.remote_id.clone(), link.to.remote_id.clone());
                linkage_map.insert(link.from.remote_id.clone(), link.clone());
            }
        }

        // Счётчики и слоты результата по исходному порядку треков.
        let mut slots: Vec<Option<TrackResult>> = (0..target_tracks.len()).map(|_| None).collect();
        let mut completed: u64 = 0;
        let mut known_liked_ids: HashSet<String> = yt_liked_ids.clone();
        let mut to_search: Vec<(usize, Track)> = Vec::new();
        let mut last_checkpoint: u64 = 0;

        for (idx, track) in target_tracks.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            let prev_video_id = previous_links.get(&track.key.remote_id);
            if let Some(video_id) = prev_video_id {
                if yt_liked_ids.contains(video_id) {
                    let mut result = base_result(idx, track);
                    result.outcome = TrackOutcome::AlreadyLiked;
                    result.matched_video_id = Some(video_id.clone());
                    result.matched_url =
                        Some(format!("https://music.youtube.com/watch?v={video_id}"));
                    result.match_kind = Some("уже был в понравившихся".into());
                    if let Some(yt_track) = yt_tracks_by_id.get(video_id) {
                        result.matched_title = Some(yt_track.title.clone());
                        result.matched_artists = yt_track
                            .artists
                            .iter()
                            .map(|a| a.name.clone())
                            .collect();
                        result.matched_duration_ms = yt_track.duration_ms;
                        result.matched_album = yt_track.album.as_ref().map(|a| a.title.clone());
                    }
                    result.note = Some("связь сохранена с прошлого запуска".into());
                    slots[idx] = Some(result.clone());
                    count_outcome(&mut report, &result);
                    completed += 1;
                    linkage_map.insert(
                        track.key.remote_id.clone(),
                        LinkageEntry {
                            from: track.key.clone(),
                            to: crate::domain::track::TrackKey {
                                provider: ProviderId::YoutubeMusic,
                                remote_id: video_id.clone(),
                                namespace: None,
                            },
                            confidence: 1.0,
                            created_at: time::OffsetDateTime::now_utc(),
                        },
                    );
                    publish(
                        &progress,
                        "Проверяю YouTube",
                        &report,
                        completed,
                        report.total,
                        track_label(track),
                        Some(result),
                        started,
                    )
                    .await;
                    continue;
                }
            }
            to_search.push((idx, track.clone()));
        }

        let mut scheduled_ids: HashSet<String> = HashSet::new();

        for chunk in to_search.chunks(SEARCH_CONCURRENCY) {
            if cancel.is_cancelled() {
                return Err(SyncError::Cancelled);
            }
            if let Some((_, first)) = chunk.first() {
                publish(
                    &progress,
                    "Ищу совпадения",
                    &report,
                    completed,
                    report.total,
                    format!(
                        "{} и ещё {}",
                        track_label(first),
                        chunk.len().saturating_sub(1)
                    ),
                    None,
                    started,
                )
                .await;
            }

            let mut join_set = tokio::task::JoinSet::new();
            for (idx, track) in chunk.iter().cloned() {
                let provider = Arc::clone(&yt);
                let matcher = Arc::clone(&self.matcher);
                let cancel_task = cancel.clone();
                join_set.spawn(async move {
                    let resolved = resolve_track(provider, matcher, track.clone(), cancel_task).await;
                    (idx, resolved)
                });
            }

            let mut resolved_batch: Vec<(usize, Result<ResolvedTrack, ProviderError>)> =
                Vec::with_capacity(chunk.len());
            while let Some(joined) = join_set.join_next().await {
                let (idx, resolved) = joined.map_err(SyncError::Worker)?;
                match &resolved {
                    Ok(_) => {}
                    Err(ProviderError::AuthorizationRequired) => {
                        return Err(SyncError::Provider(ProviderError::AuthorizationRequired))
                    }
                    Err(ProviderError::Cancelled) => return Err(SyncError::Cancelled),
                    Err(_) => {}
                }
                resolved_batch.push((idx, resolved));
            }
            resolved_batch.sort_by_key(|(idx, _)| *idx);

            let mut pending: Vec<PendingLike> = Vec::new();
            for (idx, resolved) in resolved_batch {
                let track = &target_tracks[idx];
                let resolved = match resolved {
                    Ok(r) => r,
                    Err(e) => {
                        let mut result = base_result(idx, track);
                        result.outcome = TrackOutcome::Error;
                        result.note = Some(format!("Ошибка поиска: {e}"));
                        finalize(
                            &mut slots,
                            &mut report,
                            &mut completed,
                            &progress,
                            idx,
                            result,
                            started,
                        )
                        .await;
                        continue;
                    }
                };

                match resolved.resolution {
                    Resolution::Match { candidate, matched } => {
                        let video_id = candidate.track.key.remote_id.clone();
                        let mut result = base_result(idx, track);
                        fill_match(&mut result, &candidate, &matched, &resolved.queries);
                        let is_duplicate_in_run = scheduled_ids.contains(&video_id);
                        if known_liked_ids.contains(&video_id) || is_duplicate_in_run {
                            result.outcome = TrackOutcome::AlreadyLiked;
                            if is_duplicate_in_run {
                                result.note = Some(
                                    "этот же ролик выбран для другого трека VK в этом запуске"
                                        .into(),
                                );
                            }
                            linkage_map.insert(
                                track.key.remote_id.clone(),
                                linkage_entry(track, &candidate.track, matched.score),
                            );
                            finalize(
                                &mut slots,
                                &mut report,
                                &mut completed,
                                &progress,
                                idx,
                                result,
                                started,
                            )
                            .await;
                        } else {
                            scheduled_ids.insert(video_id.clone());
                            let op = PlannedOperation {
                                id: OperationId(format!(
                                    "mig-{}-{}",
                                    idx, candidate.track.key.remote_id
                                )),
                                account: yt.account().clone(),
                                kind: OperationKind::SetLiked {
                                    track: candidate.track.key.clone(),
                                    desired: true,
                                },
                                precondition: None,
                                depends_on: vec![],
                                risk: OperationRisk::Additive,
                            };
                            pending.push(PendingLike {
                                idx,
                                op,
                                result,
                                linkage: linkage_entry(track, &candidate.track, matched.score),
                            });
                        }
                    }
                    Resolution::Ambiguous { candidate, matched } => {
                        let mut result = base_result(idx, track);
                        fill_match(&mut result, &candidate, &matched, &resolved.queries);
                        result.outcome = TrackOutcome::Ambiguous;
                        result.note = Some(format!(
                            "Есть похожий вариант, но не уверен: {} - {} (скор {:.2})",
                            candidate
                                .track
                                .artists
                                .iter()
                                .map(|a| a.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                            candidate.track.title,
                            matched.score
                        ));
                        finalize(
                            &mut slots,
                            &mut report,
                            &mut completed,
                            &progress,
                            idx,
                            result,
                            started,
                        )
                        .await;
                    }
                    Resolution::NotFound => {
                        let mut result = base_result(idx, track);
                        result.outcome = TrackOutcome::NotFound;
                        result.queries_tried = resolved.queries;
                        result.note = Some(
                            "Не найдено даже по slowed/reverb/sped up. Можно попробовать вручную."
                                .into(),
                        );
                        finalize(
                            &mut slots,
                            &mut report,
                            &mut completed,
                            &progress,
                            idx,
                            result,
                            started,
                        )
                        .await;
                    }
                    Resolution::Error(message) => {
                        let mut result = base_result(idx, track);
                        result.outcome = TrackOutcome::Error;
                        result.queries_tried = resolved.queries;
                        result.note = Some(message);
                        finalize(
                            &mut slots,
                            &mut report,
                            &mut completed,
                            &progress,
                            idx,
                            result,
                            started,
                        )
                        .await;
                    }
                }
            }

            if !pending.is_empty() {
                publish(
                    &progress,
                    "Ставлю лайки",
                    &report,
                    completed,
                    report.total,
                    pending
                        .first()
                        .map(|p| format!("{} трек(ов)", p.idx + 1))
                        .unwrap_or_default(),
                    None,
                    started,
                )
                .await;

                let batch = OperationBatch {
                    operations: pending.iter().map(|p| p.op.clone()).collect(),
                };
                let outcome = self
                    .apply_batch_with_retry(yt.as_ref(), &batch, cancel.clone())
                    .await;

                match outcome {
                    Err(SyncError::Provider(ProviderError::AuthorizationRequired)) => {
                        return Err(SyncError::Provider(ProviderError::AuthorizationRequired))
                    }
                    Err(SyncError::Cancelled) => return Err(SyncError::Cancelled),
                    Err(e) => {
                        for mut item in pending {
                            item.result.outcome = TrackOutcome::Error;
                            item.result.note = Some(format!("Не удалось поставить лайк: {e}"));
                            finalize(
                                &mut slots,
                                &mut report,
                                &mut completed,
                                &progress,
                                item.idx,
                                item.result,
                                started,
                            )
                            .await;
                        }
                    }
                    Ok(batch_outcome) => {
                        let mut statuses: HashMap<String, OperationStatus> = HashMap::new();
                        for res in batch_outcome.results {
                            statuses.insert(res.operation_id.0, res.status);
                        }
                        for mut item in pending {
                            let status = statuses.get(&item.op.id.0);
                            match status {
                                Some(OperationStatus::Applied) => {
                                    item.result.outcome = TrackOutcome::Liked;
                                    item.result.note = None;
                                    if let Some(video_id) =
                                        item.result.matched_video_id.clone()
                                    {
                                        known_liked_ids.insert(video_id);
                                    }
                                    linkage_map
                                        .insert(item.linkage.from.remote_id.clone(), item.linkage);
                                }
                                Some(OperationStatus::AlreadySatisfied) => {
                                    item.result.outcome = TrackOutcome::AlreadyLiked;
                                    item.result.note =
                                        Some("лайк уже стоял на YouTube".into());
                                    if let Some(video_id) =
                                        item.result.matched_video_id.clone()
                                    {
                                        known_liked_ids.insert(video_id);
                                    }
                                    linkage_map
                                        .insert(item.linkage.from.remote_id.clone(), item.linkage);
                                }
                                Some(OperationStatus::Rejected(reason)) => {
                                    item.result.outcome = TrackOutcome::Error;
                                    item.result.note =
                                        Some(format!("YouTube отклонил лайк: {reason:?}"));
                                }
                                Some(OperationStatus::Unknown) | None => {
                                    item.result.outcome = TrackOutcome::Error;
                                    item.result.note =
                                        Some("Результат лайка неизвестен".into());
                                }
                            }
                            finalize(
                                &mut slots,
                                &mut report,
                                &mut completed,
                                &progress,
                                item.idx,
                                item.result,
                                started,
                            )
                            .await;
                        }
                    }
                }
                scheduled_ids.clear();
            }
            if completed.saturating_sub(last_checkpoint) >= CHECKPOINT_EVERY {
                last_checkpoint = completed;
                let saved = persist_migration_snapshot(
                    &self.store,
                    self.config.snapshot_version,
                    vk.account().local_id,
                    &vk_snap,
                    &linkage_map,
                    completed,
                )
                .await?;
                report.snapshot_id = Some(saved);
            }
        }

        // Собираем слепок VK и связи в порядке медиатеки.
        report.results = slots.into_iter().flatten().collect();
        report.snapshot_id = Some(
            persist_migration_snapshot(
                &self.store,
                self.config.snapshot_version,
                vk.account().local_id,
                &vk_snap,
                &linkage_map,
                target_tracks.len() as u64,
            )
            .await?,
        );
        report.elapsed_ms = started.elapsed().as_millis() as u64;

        publish(
            &progress,
            "Готово",
            &report,
            report.total,
            report.total,
            String::new(),
            None,
            started,
        )
        .await;
        Ok(report)
    }

    /// Получить последний слепок провайдера.
    #[allow(dead_code)]
    pub async fn latest_snapshot(
        &self,
        provider: ProviderId,
        _account: &AccountKey,
    ) -> Result<Option<AccountSnapshot>, SyncError> {
        self.store.latest_snapshot(provider).await.map_err(SyncError::from)
    }
}

/// Сохраняет слепок VK со связями, накопленными миграцией.
/// Вызывается периодически и в конце, чтобы прерванный запуск можно было продолжить.
async fn persist_migration_snapshot(
    store: &SqliteStore,
    schema_version: u32,
    account_local_id: uuid::Uuid,
    vk_snap: &FetchedSnapshot,
    linkage_map: &HashMap<String, LinkageEntry>,
    processed: u64,
) -> Result<String, SyncError> {
    let mut ordered_linkage = Vec::new();
    let mut linked_seen: HashSet<String> = HashSet::new();
    for track in &vk_snap.tracks {
        if let Some(entry) = linkage_map.get(&track.key.remote_id) {
            if linked_seen.insert(track.key.remote_id.clone()) {
                ordered_linkage.push(entry.clone());
            }
        }
    }

    let now = time::OffsetDateTime::now_utc();
    let seed = format!(
        "{:?}{}{}{}",
        ProviderId::Vk,
        now.unix_timestamp_nanos(),
        ordered_linkage.len(),
        processed
    );
    let digest = blake3::hash(seed.as_bytes());
    let mut id_bytes = [0u8; 32];
    id_bytes.copy_from_slice(digest.as_bytes());
    let snapshot = AccountSnapshot {
        id: SnapshotId(id_bytes),
        provider: ProviderId::Vk,
        account_local_id,
        created_at: now,
        schema_version,
        tracks: vk_snap.tracks.clone(),
        liked: vk_snap.liked.clone(),
        playlists: vk_snap.playlists.clone(),
        linkage: ordered_linkage,
        provider_revision: None,
    };
    let saved_id = store.save_snapshot(snapshot).await.map_err(SyncError::from)?;
    Ok(saved_id
        .0
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

struct PendingLike {
    idx: usize,
    op: PlannedOperation,
    result: TrackResult,
    linkage: LinkageEntry,
}

enum Resolution {
    Match {
        candidate: TrackCandidate,
        matched: MatchResult,
    },
    Ambiguous {
        candidate: TrackCandidate,
        matched: MatchResult,
    },
    NotFound,
    Error(String),
}

struct ResolvedTrack {
    resolution: Resolution,
    queries: Vec<String>,
}

fn artist_names(track: &Track) -> Vec<String> {
    track.artists.iter().map(|a| a.name.clone()).collect()
}

fn track_label(track: &Track) -> String {
    let artists = artist_names(track);
    if artists.is_empty() {
        track.title.clone()
    } else {
        format!("{} - {}", artists.join(", "), track.title)
    }
}

fn base_result(idx: usize, track: &Track) -> TrackResult {
    TrackResult {
        index: idx as u64 + 1,
        vk_id: track.key.remote_id.clone(),
        source_title: track.title.clone(),
        source_artists: artist_names(track),
        source_duration_ms: track.duration_ms,
        outcome: TrackOutcome::NotFound,
        matched_title: None,
        matched_artists: Vec::new(),
        matched_video_id: None,
        matched_url: None,
        matched_duration_ms: None,
        score: None,
        match_kind: None,
        is_variant: false,
        matched_variant: None,
        matched_album: None,
        queries_tried: Vec::new(),
        note: None,
    }
}

fn match_kind_label(matched: &MatchResult) -> String {
    match matched.stage {
        MatchStage::Exact => match &matched.candidate_variant {
            Some(v) => format!("точное совпадение ({v})"),
            None => "точное совпадение".into(),
        },
        MatchStage::TokenEquals => "совпадение по словам".into(),
        MatchStage::HighSimilarity => match &matched.candidate_variant {
            Some(v) => format!("уверенное совпадение ({v})"),
            None => "уверенное совпадение".into(),
        },
        MatchStage::Variant => match &matched.candidate_variant {
            Some(v) => format!("другой формат: {v}"),
            None => "другой формат".into(),
        },
        MatchStage::Ambiguous => "спорное совпадение".into(),
        MatchStage::NoMatch => "нет совпадения".into(),
    }
}

fn fill_match(
    result: &mut TrackResult,
    candidate: &TrackCandidate,
    matched: &MatchResult,
    queries: &[String],
) {
    result.matched_title = Some(candidate.track.title.clone());
    result.matched_artists = artist_names(&candidate.track);
    result.matched_video_id = Some(candidate.track.key.remote_id.clone());
    result.matched_url = Some(format!(
        "https://music.youtube.com/watch?v={}",
        candidate.track.key.remote_id
    ));
    result.matched_duration_ms = candidate.track.duration_ms;
    result.score = Some(matched.score);
    result.match_kind = Some(match_kind_label(matched));
    result.is_variant = matched.found_other_version();
    result.matched_variant = matched.candidate_variant.clone();
    result.matched_album = candidate.track.album.as_ref().map(|a| a.title.clone());
    result.queries_tried = queries.to_vec();
}

fn linkage_entry(from: &Track, to: &Track, confidence: f32) -> LinkageEntry {
    LinkageEntry {
        from: from.key.clone(),
        to: to.key.clone(),
        confidence,
        created_at: time::OffsetDateTime::now_utc(),
    }
}

fn count_outcome(report: &mut MigrationReport, result: &TrackResult) {
    match result.outcome {
        TrackOutcome::Liked => report.liked += 1,
        TrackOutcome::AlreadyLiked => report.already_liked += 1,
        TrackOutcome::NotFound => report.not_found += 1,
        TrackOutcome::Ambiguous => report.ambiguous += 1,
        TrackOutcome::Error => report.errors += 1,
    }
    if result.is_variant
        && matches!(
            result.outcome,
            TrackOutcome::Liked | TrackOutcome::AlreadyLiked
        )
    {
        report.variant_matched += 1;
    }
}

async fn publish(
    tx: &tokio::sync::mpsc::Sender<SyncProgress>,
    phase: &str,
    report: &MigrationReport,
    completed: u64,
    total: u64,
    current: String,
    last_result: Option<TrackResult>,
    started: Instant,
) {
    let progress = SyncProgress {
        phase: phase.to_owned(),
        completed,
        total,
        current,
        liked: report.liked,
        already_liked: report.already_liked,
        variant_matched: report.variant_matched,
        not_found: report.not_found,
        ambiguous: report.ambiguous,
        errors: report.errors,
        elapsed_ms: started.elapsed().as_millis() as u64,
        last_result,
    };
    let _ = tx.send(progress).await;
}

async fn finalize(
    slots: &mut [Option<TrackResult>],
    report: &mut MigrationReport,
    completed: &mut u64,
    progress: &tokio::sync::mpsc::Sender<SyncProgress>,
    idx: usize,
    result: TrackResult,
    started: Instant,
) {
    let current = if result.source_artists.is_empty() {
        result.source_title.clone()
    } else {
        format!(
            "{} - {}",
            result.source_artists.join(", "),
            result.source_title
        )
    };
    *completed += 1;
    count_outcome(report, &result);
    slots[idx] = Some(result.clone());
    publish(
        progress,
        "Ищу совпадения",
        report,
        *completed,
        report.total,
        current,
        Some(result),
        started,
    )
    .await;
}

/// Возможные поисковые запросы: обычный, без фильтра песен и варианты.
fn build_search_queries(track: &Track) -> Vec<(String, bool)> {
    let artists = track
        .artists
        .iter()
        .map(|a| a.name.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let title_raw = track.title.trim();
    let base = if artists.is_empty() {
        title_raw.to_owned()
    } else {
        format!("{artists} - {title_raw}")
    };
    let base_title = normalize_string(title_raw);
    let base_title = if base_title.is_empty() {
        title_raw.to_lowercase()
    } else {
        base_title
    };
    let variant_query = |suffix: &str| {
        if artists.is_empty() {
            format!("{base_title} {suffix}")
        } else {
            format!("{artists} {base_title} {suffix}")
        }
    };

    let mut out: Vec<(String, bool)> = vec![(base.clone(), true), (base, false)];
    for suffix in ["slowed reverb", "sped up", "nightcore"] {
        let q = variant_query(suffix);
        if !out.iter().any(|(existing, _)| existing.eq_ignore_ascii_case(&q)) {
            out.push((q, false));
        }
    }
    out
}

async fn search_with_retry(
    yt: &dyn MusicProvider,
    text: &str,
    songs_only: bool,
    cancel: &CancellationToken,
) -> Result<Vec<TrackCandidate>, ProviderError> {
    let mut last_error: Option<ProviderError> = None;
    for attempt in 0..4u32 {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        match yt.search_text(text, songs_only, cancel.clone()).await {
            Ok(candidates) => return Ok(candidates),
            Err(ProviderError::AuthorizationRequired) => {
                return Err(ProviderError::AuthorizationRequired)
            }
            Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
            Err(ProviderError::RateLimited { retry_after }) => {
                if attempt == 3 {
                    return Err(ProviderError::RateLimited { retry_after });
                }
                let delay = retry_after.unwrap_or_else(|| {
                    Duration::from_millis(1200 + 900 * attempt as u64 + rand::rng().random_range(0..400))
                });
                tokio::select! {
                    _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                    _ = tokio::time::sleep(delay) => {}
                }
                last_error = Some(ProviderError::RateLimited { retry_after });
            }
            Err(e)
                if attempt < 2
                    && matches!(
                        e,
                        ProviderError::Transport(_)
                            | ProviderError::Timeout
                            | ProviderError::Unavailable
                    ) =>
            {
                last_error = Some(e);
                tokio::select! {
                    _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                    _ = tokio::time::sleep(Duration::from_millis(700 * (attempt as u64 + 1))) => {}
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_error.unwrap_or(ProviderError::Unavailable))
}

fn better_match(
    candidate: &TrackCandidate,
    matched: &MatchResult,
    best: &Option<(TrackCandidate, MatchResult)>,
) -> bool {
    match best {
        None => true,
        Some((best_candidate, best_matched)) => {
            let new_rank = matched.stage.rank();
            let old_rank = best_matched.stage.rank();
            if new_rank != old_rank {
                new_rank > old_rank
            } else if (matched.score - best_matched.score).abs() > 1e-4 {
                matched.score > best_matched.score
            } else {
                candidate.relevance > best_candidate.relevance
            }
        }
    }
}

async fn resolve_track(
    yt: Arc<dyn MusicProvider>,
    matcher: Arc<FuzzyMatcher>,
    track: Track,
    cancel: CancellationToken,
) -> Result<ResolvedTrack, ProviderError> {
    let artist_names = artist_names(&track);
    let query = TrackQuery {
        title: track.title.clone(),
        artists: artist_names,
        duration_ms: track.duration_ms,
        album: track.album.as_ref().map(|a| a.title.clone()),
    };
    let queries = build_search_queries(&track);
    let mut queries_tried: Vec<String> = Vec::new();
    let mut best_confident: Option<(TrackCandidate, MatchResult)> = None;
    let mut best_ambiguous: Option<(TrackCandidate, MatchResult)> = None;
    let mut last_error: Option<String> = None;

    for (text, songs_only) in queries {
        queries_tried.push(text.clone());
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        let candidates = match search_with_retry(yt.as_ref(), &text, songs_only, &cancel).await {
            Ok(list) => list,
            Err(ProviderError::AuthorizationRequired) => {
                return Err(ProviderError::AuthorizationRequired)
            }
            Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
            Err(e) => {
                last_error = Some(e.to_string());
                continue;
            }
        };
        for candidate in candidates.iter().cloned() {
            let matched = matcher.match_track(&query, &candidate.track);
            if matched.is_confident() {
                if better_match(&candidate, &matched, &best_confident) {
                    best_confident = Some((candidate.clone(), matched.clone()));
                }
            } else if matched.stage == MatchStage::Ambiguous
                && better_match(&candidate, &matched, &best_ambiguous)
            {
                best_ambiguous = Some((candidate, matched));
            }
        }
        // Точное/уверенное совпадение в текущем запросе: дальше искать
        // варианты не нужно. Variant-совпадение (rank 2) проверяем дальше,
        // чтобы иметь шанс найти базовый релиз.
        if let Some((_, ref best)) = best_confident {
            if best.stage.rank() >= MatchStage::HighSimilarity.rank() {
                let (candidate, matched) = best_confident.take().unwrap();
                return Ok(ResolvedTrack {
                    resolution: Resolution::Match {
                        candidate,
                        matched,
                    },
                    queries: queries_tried,
                });
            }
        }
    }

    if let Some((candidate, matched)) = best_confident {
        return Ok(ResolvedTrack {
            resolution: Resolution::Match {
                candidate,
                matched,
            },
            queries: queries_tried,
        });
    }
    if let Some((candidate, matched)) = best_ambiguous {
        return Ok(ResolvedTrack {
            resolution: Resolution::Ambiguous {
                candidate,
                matched,
            },
            queries: queries_tried,
        });
    }
    if let Some(error) = last_error {
        return Ok(ResolvedTrack {
            resolution: Resolution::Error(format!("Поиск не удался: {error}")),
            queries: queries_tried,
        });
    }
    Ok(ResolvedTrack {
        resolution: Resolution::NotFound,
        queries: queries_tried,
    })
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
