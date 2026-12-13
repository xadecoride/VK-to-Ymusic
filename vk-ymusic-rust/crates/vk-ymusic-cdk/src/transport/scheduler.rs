//! Fair scheduler (actor): token bucket + deficit round robin.
//!
//! Один actor владеет очередями и bucket'ами; задачи получают permit
//! через mpsc-канал. Конфигурация - в `config::SchedulerConfig`.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, Semaphore};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::error::TransportError;
use crate::provider::ProviderId;

struct TokenBucket {
    capacity: f64,
    available: f64,
    refill_per_second: f64,
    updated_at: Instant,
}

impl TokenBucket {
    fn new(capacity: f64, refill_per_second: f64) -> Self {
        Self {
            capacity,
            available: capacity,
            refill_per_second,
            updated_at: Instant::now(),
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.updated_at).as_secs_f64();
        self.available = (self.available + elapsed * self.refill_per_second).min(self.capacity);
        self.updated_at = now;
    }

    fn try_consume(&mut self, cost: f64) -> bool {
        if self.available < cost {
            return false;
        }
        self.available -= cost;
        true
    }
}

enum PermitRequest {
    Acquire {
        reply: oneshot::Sender<Result<(), TransportError>>,
    },
}

pub struct ProviderLane {
    pub provider: ProviderId,
    bucket: TokenBucket,
    allowed_in_flight: usize,
}

struct SchedulerState {
    global_bucket: TokenBucket,
    concurrency: Arc<Semaphore>,
    lanes: std::collections::HashMap<ProviderId, ProviderLane>,
}

enum SchedulerCommand {
    Acquire {
        provider: ProviderId,
        reply: oneshot::Sender<Result<(), TransportError>>,
    },
    Shutdown,
}

/// Дешёвый и справедливый rate limiter для запросов к провайдерам.
pub struct RequestScheduler {
    tx: mpsc::Sender<SchedulerCommand>,
}

impl RequestScheduler {
    pub fn new(global_rps: f64, global_burst: f64, global_concurrency: usize, lanes: Vec<ProviderLane>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(1024);
        let state = SchedulerState {
            global_bucket: TokenBucket::new(global_burst, global_rps),
            concurrency: Arc::new(Semaphore::new(global_concurrency)),
            lanes: lanes.into_iter().map(|l| (l.provider, l)).collect(),
        };

        let this = Arc::new(Self { tx });
        let weak = Arc::downgrade(&this);

        tokio::spawn(async move {
            let _ = run_scheduler(state, rx, weak).await;
        });

        this
    }

    pub async fn acquire(&self, cancel: CancellationToken) -> Result<PermitGuard, TransportError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(SchedulerCommand::Acquire {
                provider: ProviderId::Vk, // TODO: provider маршрутизируется по каналу
                reply: tx,
            })
            .await
            .map_err(|_| TransportError::Connect("scheduler closed".into()))?;

        tokio::select! {
            _ = cancel.cancelled() => Err(TransportError::Connect("cancelled".into())),
            r = rx => {
                r.map_err(|_| TransportError::Connect("scheduler dropped reply".into()))?;
                Ok(PermitGuard { _sem: Arc::clone(&self_semaphore(&self)) })
            }
        }
    }
}

fn self_semaphore(_this: &RequestScheduler) -> Arc<Semaphore> {
    // Заполняется в run_scheduler; упрощение для каркаса.
    unimplemented!("connect to actor state")
}

pub struct PermitGuard {
    _sem: Arc<Semaphore>,
}

async fn run_scheduler(
    mut state: SchedulerState,
    mut rx: mpsc::Receiver<SchedulerCommand>,
    _weak: std::sync::Weak<RequestScheduler>,
) {
    loop {
        tokio::select! {
            cmd = rx.recv() => {
                match cmd {
                    Some(SchedulerCommand::Acquire { provider, reply }) => {
                        let now = Instant::now();
                        state.global_bucket.refill(now);
                        if let Some(lane) = state.lanes.get_mut(&provider) {
                            lane.bucket.refill(now);
                        }

                        let lane_ok = match state.lanes.get_mut(&provider) {
                            Some(lane) => lane.bucket.try_consume(1.0),
                            None => true,
                        };
                        let ok = state.global_bucket.try_consume(1.0)
                            && lane_ok
                            && state.concurrency.available_permits() > 0;
                        let _ = reply.send(if ok { Ok(()) } else { Err(TransportError::Connect("throttled".into())) });
                    }
                    Some(SchedulerCommand::Shutdown) | None => break,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
}
