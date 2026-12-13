# Архитектура `vk-ymusic-cdk`

Я бы строил приложение по принципу **Local-First + Hexagonal Architecture + Functional Core / Imperative Shell**, где вся бизнес-логика синхронизации находится в отдельной Rust-библиотеке, а пользовательский интерфейс отвечает исключительно за отображение состояния и передачу команд.

Ключевой архитектурный инвариант: **CDK ничего не знает о Tauri, WebView, Android Activity, системном трее и жизненном цикле конкретного UI-фреймворка**.

В качестве оболочки рекомендую **Tauri 2**: он позволяет использовать единое Rust-ядро на Linux, macOS, Windows и Android, а также предоставляет инфраструктуру сборки практически всех требуемых форматов.

В части авторизации закладываю документированные способы доступа, официальные механизмы аутентификации и поддерживаемые SDK. Эмуляцию приватных браузерных сессий через извлечение, подстановку или воспроизведение сессионных cookie проектировать не буду. Это не мешает построить полноценную архитектуру HTTP-транспорта, управления авторизацией, обработки истечения сессий и восстановления синхронизации. Доступность конкретных операций VK Music и Яндекс Музыки необходимо отдельно подтвердить по поддерживаемым интерфейсам сервисов.

---

# 1. Ядро `vk-ymusic-cdk`

## 1.1. Общая архитектура

### Структура репозитория

```text
vk-ymusic/
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── .cargo/
│   └── config.toml
│
├── crates/
│   ├── vk-ymusic-cdk/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── config.rs
│   │       ├── error.rs
│   │       ├── engine.rs
│   │       │
│   │       ├── domain/
│   │       │   ├── account.rs
│   │       │   ├── track.rs
│   │       │   ├── playlist.rs
│   │       │   └── operation.rs
│   │       │
│   │       ├── provider/
│   │       │   ├── mod.rs
│   │       │   ├── capabilities.rs
│   │       │   ├── vk/
│   │       │   └── ymusic/
│   │       │
│   │       ├── transport/
│   │       │   ├── http.rs
│   │       │   ├── auth.rs
│   │       │   ├── scheduler.rs
│   │       │   └── retry.rs
│   │       │
│   │       ├── snapshot/
│   │       │   ├── model.rs
│   │       │   ├── diff.rs
│   │       │   ├── history.rs
│   │       │   └── rollback.rs
│   │       │
│   │       ├── matching/
│   │       │   ├── normalize.rs
│   │       │   ├── tokenize.rs
│   │       │   ├── index.rs
│   │       │   ├── score.rs
│   │       │   └── rank.rs
│   │       │
│   │       └── storage/
│   │           ├── sqlite.rs
│   │           ├── migrations.rs
│   │           └── journal.rs
│   │
│   └── test-support/
│
├── apps/
│   ├── desktop-mobile/
│   │   ├── src/
│   │   ├── package.json
│   │   └── src-tauri/
│   │       ├── Cargo.toml
│   │       ├── tauri.conf.json
│   │       ├── capabilities/
│   │       ├── icons/
│   │       └── src/
│   │
│   └── cli/
│
├── assets/
├── migrations/
├── xtask/
└── .github/
    └── workflows/
```

### Логические слои

```text
┌────────────────────────────────────────────────────┐
│                     UI Layer                       │
│       Tauri Desktop / Android / CLI / Tests       │
└─────────────────────────┬──────────────────────────┘
                          │ Commands / Events
┌─────────────────────────▼──────────────────────────┐
│                 Application Layer                  │
│                                                    │
│          SyncEngine / SyncCoordinator              │
│          JobManager / Cancellation                 │
│          Progress / Conflict Resolution            │
└───────────────┬──────────────────┬─────────────────┘
                │                  │
┌───────────────▼──────────┐ ┌─────▼─────────────────┐
│       Domain Layer       │ │    Provider Ports     │
│                          │ │                       │
│ AccountSnapshot          │ │ MusicProvider         │
│ DiffEngine               │ │ SnapshotRepository    │
│ FuzzyMatcher             │ │ CredentialStore       │
│ OperationPlan            │ │ OperationJournal      │
└──────────────────────────┘ └─────┬─────────────────┘
                                   │
┌──────────────────────────────────▼─────────────────┐
│                Infrastructure Layer                │
│                                                    │
│     HTTP Transport        SQLite       Keystore    │
│     Rate Limiter          Retry        Adapters    │
└────────────────────────────────────────────────────┘
```

### Основные решения

| Компонент | Решение | Обоснование |
|---|---|---|
| Runtime | Tokio | Зрелая асинхронная экосистема |
| HTTP | reqwest + rustls | Единое поведение TLS на платформах |
| Хранилище | SQLite | Транзакционность, локальность, Android |
| Конкурентность | `JoinSet` + `CancellationToken` | Контролируемый жизненный цикл задач |
| События | `watch`, `broadcast`, `mpsc` | Разделение состояния и команд |
| Ошибки | `thiserror` | Типизированный публичный API |
| Ошибки оболочки | `anyhow` | Контекст на границе приложения |
| UI | Tauri 2 | Desktop и Android |
| Сериализация | Serde | Единые DTO, конфигурация и IPC |
| Логирование | tracing | Структурированные события и spans |

---

## 1.2. Асинхронный runtime

### Решение: Single Runtime

На процесс должен приходиться **один основной асинхронный Tokio runtime**, которым владеет приложение-хост.

CDK не должен:

- создавать собственный `Runtime`;
- использовать `#[tokio::main]` внутри библиотеки;
- вызывать вложенный `block_on`;
- создавать неуправляемые фоновые задачи;
- блокировать async executor синхронными операциями SQLite.

CDK предоставляет асинхронный API:

```rust
pub struct SyncEngine {
    providers: ProviderRegistry,
    repository: Arc<dyn SnapshotRepository>,
    journal: Arc<dyn OperationJournal>,
    scheduler: Arc<RequestScheduler>,
    matcher: Arc<FuzzyMatcher>,
    config: Arc<EngineConfig>,
}
```

```rust
impl SyncEngine {
    pub async fn synchronize(
        &self,
        request: SyncRequest,
        cancel: CancellationToken,
    ) -> Result<SyncReport, SyncError>;

    pub async fn preview(
        &self,
        request: SyncRequest,
        cancel: CancellationToken,
    ) -> Result<SyncPlan, SyncError>;

    pub async fn apply(
        &self,
        plan: SyncPlan,
        cancel: CancellationToken,
    ) -> Result<SyncReport, SyncError>;

    pub async fn rollback(
        &self,
        target: SnapshotId,
        cancel: CancellationToken,
    ) -> Result<SyncPlan, SyncError>;
}
```

Здесь и далее фрагменты Rust показывают ключевые интерфейсы и модели; вспомогательные типы, импорты и часть реализаций опущены.

### Интеграция с Tauri

По умолчанию можно использовать runtime, предоставляемый Tauri.

Если необходимы собственные настройки executor, приложение может зарегистрировать существующий Tokio handle до инициализации Tauri:

```rust
fn main() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("vk-ymusic-worker")
        .build()?;

    tauri::async_runtime::set(runtime.handle().clone());

    tauri::Builder::default()
        .run(tauri::generate_context!())?;

    Ok(())
}
```

Важно, чтобы объект `runtime` оставался жив до завершения приложения.

Для Android предпочтительно использовать runtime, управляемый Tauri, не создавая второй executor при повторной инициализации мобильного интерфейса.

### Runtime не равен всем потокам процесса

Требование single runtime не означает, что абсолютно вся программа должна исполняться на одном пуле потоков.

Допустимо иметь:

- основной Tokio runtime для I/O;
- отдельный поток SQLite;
- ограниченный CPU-пул для fuzzy matching;
- системный UI event loop.

Это разные задачи с различными характеристиками нагрузки.

---

## 1.3. Structured concurrency

У каждой синхронизации должен быть владелец, дерево отмены и контролируемый жизненный цикл.

```text
Application
│
├── Scheduler
├── StorageWorker
│
└── SyncJob #42
    ├── Fetch VK Snapshot
    ├── Fetch Ymusic Snapshot
    ├── Match Candidates
    ├── Build Diff
    └── Apply Operations
        ├── Batch #1
        ├── Batch #2
        └── Batch #3
```

### Контекст выполнения

```rust
use std::sync::Arc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct JobContext {
    pub job_id: JobId,
    pub cancel: CancellationToken,
    pub progress: watch::Sender<SyncProgress>,
}
```

```rust
#[derive(Debug, Clone)]
pub struct SyncProgress {
    pub phase: SyncPhase,
    pub completed: u64,
    pub total: Option<u64>,
    pub warnings: u32,
}

#[derive(Debug, Clone, Copy)]
pub enum SyncPhase {
    ValidatingAccounts,
    FetchingSnapshots,
    Matching,
    BuildingPlan,
    AwaitingConfirmation,
    ApplyingOperations,
    Verifying,
    Completed,
    Cancelled,
}
```

`watch` подходит для прогресса лучше `broadcast`: UI обычно требуется последнее состояние, а не история каждого изменения счётчика.

Для событий, которые нельзя потерять, например запроса ручного подтверждения, используется персистентное состояние задания и канал уведомлений.

### Параллельная загрузка слепков

```rust
pub async fn fetch_both(
    left: Arc<dyn MusicProvider>,
    right: Arc<dyn MusicProvider>,
    cancel: CancellationToken,
) -> Result<(FetchedSnapshot, FetchedSnapshot), SyncError> {
    let left_cancel = cancel.child_token();
    let right_cancel = cancel.child_token();

    tokio::select! {
        _ = cancel.cancelled() => {
            Err(SyncError::Cancelled)
        }

        result = async {
            tokio::try_join!(
                left.fetch_snapshot(left_cancel),
                right.fetch_snapshot(right_cancel),
            )
        } => {
            result.map_err(SyncError::from)
        }
    }
}
```

Для динамического числа независимых задач используется `JoinSet`.

```rust
use tokio::task::JoinSet;

async fn drain_jobs(
    mut jobs: JoinSet<Result<(), SyncError>>,
    cancel: CancellationToken,
) -> Result<(), SyncError> {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                jobs.shutdown().await;
                return Err(SyncError::Cancelled);
            }

            next = jobs.join_next() => {
                match next {
                    Some(Ok(Ok(()))) => {}

                    Some(Ok(Err(error))) => {
                        cancel.cancel();
                        jobs.shutdown().await;
                        return Err(error);
                    }

                    Some(Err(error)) => {
                        cancel.cancel();
                        jobs.shutdown().await;
                        return Err(SyncError::Worker(error));
                    }

                    None => return Ok(()),
                }
            }
        }
    }
}
```

### Важный нюанс отмены

Для операций чтения отмена обычно безопасна.

Для операций записи отмена HTTP-запроса **не гарантирует**, что удалённый сервис не успел применить изменение.

Поэтому исполнитель записей должен:

1. Зафиксировать намерение в локальном журнале.
2. Отправить запрос.
3. Зафиксировать подтверждённый результат.
4. При неопределённом исходе перейти в состояние `Unknown`.
5. На следующем запуске проверить фактическое состояние провайдера.

Для записей предпочтительнее cooperative cancellation: перестать запускать новые операции, дать текущим ограниченное время на завершение и сохранить неподтверждённые результаты для последующей сверки.

---

## 1.4. Абстракция `MusicProvider`

### Выбор между generic и dynamic dispatch

Возможны два варианта:

```rust
pub struct SyncEngine<V, Y>
where
    V: MusicProvider,
    Y: MusicProvider,
{
    vk: V,
    ymusic: Y,
}
```

Или:

```rust
pub struct SyncEngine {
    providers: BTreeMap<ProviderId, Arc<dyn MusicProvider>>,
}
```

Я рекомендую второй вариант.

Причины:

- подключение адаптеров через Cargo features;
- простой mock provider для тестов;
- поддержка нескольких аккаунтов;
- отсутствие распространения generic-параметров по всей архитектуре;
- возможность добавить файловый импорт или другой музыкальный сервис.

Стоимость dynamic dispatch ничтожна относительно сетевого запроса.

Для объектобезопасного async API удобно использовать `async-trait`.

### Идентификаторы

```rust
#[derive(
    Debug, Clone, Copy, PartialEq,
    Eq, Hash, PartialOrd, Ord,
    Serialize, Deserialize,
)]
pub enum ProviderId {
    Vk,
    Ymusic,
}
```

```rust
#[derive(
    Clone, PartialEq, Eq,
    PartialOrd, Ord, Hash,
    Serialize, Deserialize,
)]
pub struct AccountKey {
    pub provider: ProviderId,
    pub local_id: uuid::Uuid,
}
```

Внешние идентификаторы лучше хранить как opaque-значения, а не предполагать, что у всех сервисов они являются `u64`.

```rust
pub struct RemoteTrackId(pub String);
pub struct RemotePlaylistId(pub String);
pub struct RemoteRevision(pub String);
```

### Capabilities

Одинаковые названия операций не гарантируют одинаковой семантики у провайдеров.

```rust
#[derive(Debug, Clone)]
pub struct ProviderCapabilities {
    pub read_likes: bool,
    pub write_likes: bool,

    pub read_playlists: bool,
    pub create_playlists: bool,
    pub edit_playlists: bool,
    pub delete_playlists: bool,

    pub reorder_tracks: bool,
    pub duplicate_tracks: bool,

    pub revision_preconditions: bool,
    pub idempotency_keys: bool,

    pub max_batch_size: Option<usize>,
}
```

Capability-модель предотвращает ситуации, когда универсальное ядро обещает операцию, которую конкретный провайдер не поддерживает.

Например, если доступно только чтение медиатеки, адаптер работает в режиме `ReadOnly`.

### Основной trait

```rust
use async_trait::async_trait;

#[async_trait]
pub trait MusicProvider: Send + Sync {
    fn provider_id(&self) -> ProviderId;

    fn account(&self) -> &AccountKey;

    fn capabilities(&self) -> &ProviderCapabilities;

    async fn validate_session(
        &self,
        cancel: CancellationToken,
    ) -> Result<AuthState, ProviderError>;

    async fn fetch_snapshot(
        &self,
        cancel: CancellationToken,
    ) -> Result<FetchedSnapshot, ProviderError>;

    async fn apply_ops(
        &self,
        batch: &OperationBatch,
        cancel: CancellationToken,
    ) -> Result<BatchOutcome, ProviderError>;

    async fn search_tracks(
        &self,
        query: &TrackQuery,
        cancel: CancellationToken,
    ) -> Result<Vec<TrackCandidate>, ProviderError>;
}
```

`search_tracks` реализуется только при наличии поддерживаемого поиска. В остальных случаях адаптер возвращает `Unsupported`, а matcher работает по доступному локальному каталогу или импортированному слепку.

### Результат применения batch

Нельзя предполагать, что удалённый batch атомарен.

```rust
pub struct BatchOutcome {
    pub results: Vec<OperationOutcome>,
    pub resulting_revision: Option<RemoteRevision>,
}

pub struct OperationOutcome {
    pub operation_id: OperationId,
    pub status: OperationStatus,
}

pub enum OperationStatus {
    Applied,
    AlreadySatisfied,
    Rejected(ProviderRejection),
    Unknown,
}
```

Это позволяет корректно продолжить синхронизацию после частично выполненного пакета.

---

## 1.5. HTTP-транспорт и авторизация

### Архитектурное решение

Общий транспорт не должен знать бизнес-семантику плейлистов или особенности аккаунта.

```text
MusicProvider
      │
      ▼
Provider-specific API adapter
      │
      ├── Supported authorization integration
      ├── DTO serialization
      └── Provider error mapping
      │
      ▼
HttpTransport
      │
      ├── Timeout
      ├── Request scheduling
      ├── Retry classification
      ├── Cancellation
      └── Telemetry
      │
      ▼
reqwest::Client
```

Главное — разделить:

- HTTP connection pool;
- авторизационное состояние;
- бизнес-логику адаптера;
- политику повторов.

### HTTP-клиент

```rust
use reqwest::{
    Client,
    redirect::Policy,
};

use std::time::Duration;

#[derive(Clone)]
pub struct HttpTransport {
    client: Client,
    scheduler: Arc<RequestScheduler>,
}

impl HttpTransport {
    pub fn new(
        scheduler: Arc<RequestScheduler>,
    ) -> Result<Self, TransportError> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(4)
            .redirect(Policy::none())
            .user_agent("vk-ymusic-cdk/0.1")
            .build()?;

        Ok(Self {
            client,
            scheduler,
        })
    }
}
```

`reqwest::Client` уже содержит разделяемое внутреннее состояние и недорого клонируется.

Дополнительный `Arc<Mutex<Client>>` не нужен.

### Почему rustls

| Характеристика | rustls | native-tls |
|---|---|---|
| Linux | Хорошая переносимость | Может зависеть от OpenSSL |
| Windows | Единая реализация TLS | Системный TLS |
| macOS | Единая реализация TLS | Системная интеграция |
| Android | Удобная кросс-компиляция | Сложнее интеграция |
| Предсказуемость CI | Высокая | Зависит от платформы |

При наличии требований к корпоративным системным сертификатам стоит отдельно выбрать поддержку системного trust store.

### Модель авторизации

```rust
#[derive(Debug, Clone)]
pub enum AuthState {
    Authorized,

    AuthorizationRequired,

    Expired,

    UserActionRequired {
        reason: UserAction,
    },

    InsufficientPermissions,

    TemporarilyUnavailable,
}

#[derive(Debug, Clone)]
pub enum UserAction {
    Reauthorize,
    CompleteProviderVerification,
    GrantPermissions,
}
```

```rust
#[async_trait]
pub trait AuthorizationBroker: Send + Sync {
    async fn status(
        &self,
        account: &AccountKey,
    ) -> Result<AuthState, AuthorizationError>;

    async fn begin_authorization(
        &self,
        account: &AccountKey,
    ) -> Result<AuthorizationFlow, AuthorizationError>;

    async fn sign_out(
        &self,
        account: &AccountKey,
    ) -> Result<(), AuthorizationError>;
}
```

Авторизационную интеграцию следует реализовывать через поддерживаемые механизмы конкретного сервиса.

При наличии официального OAuth для публичного клиента предпочтителен Authorization Code + PKCE с системным браузером.

Не следует встраивать долговременные конфиденциальные клиентские секреты в распространяемый desktop- или Android-бинарник.

### Хранение авторизационного состояния

| ОС | Механизм |
|---|---|
| Windows | Credential Manager |
| macOS | Keychain |
| Linux | Secret Service при наличии |
| Android | Android Keystore и защищённое хранилище приложения |

В SQLite сохраняются только сведения об аккаунте, настройках синхронизации и неприватные ссылки на авторизационную интеграцию.

Авторизационные данные не должны попадать в:

- UI events;
- IPC DTO;
- логи;
- диагностические архивы;
- экспортируемые слепки медиатеки.

---

## 1.6. Rate limiter: Token Bucket + Fair Scheduler

### Почему недостаточно одного Semaphore

`Semaphore` ограничивает число одновременно выполняющихся запросов, но не их частоту.

Например:

```text
Concurrency = 4
Latency = 20 ms

Теоретическая пропускная способность:
4 / 0.020 = 200 запросов/сек.
```

Поэтому необходимо независимо контролировать:

1. Скорость запросов.
2. Максимальный burst.
3. Число запросов in-flight.
4. Распределение ресурсов между провайдерами.
5. Временные ограничения, сообщённые самим API.

### Архитектура

```text
VK Requests ───────► VK Queue ───────┐
                                     │
                                     ▼
                              Fair Scheduler
                                     ▲
                                     │
Ymusic Requests ─► Ymusic Queue ─────┘
                                     │
                                     ▼
                           Global Token Bucket
                                     │
                                     ▼
                         Provider Token Bucket
                                     │
                                     ▼
                         Global/Provider Limits
                                     │
                                     ▼
                                 Transport
```

### Token Bucket

Для каждого bucket:

\[
T(t)=\min(B,T(t_0)+R\cdot(t-t_0))
\]

Где:

- \(B\) — максимальная ёмкость;
- \(R\) — скорость восстановления токенов;
- \(T(t)\) — доступное число токенов;
- стоимость запроса — один или несколько токенов.

### Структура

```rust
use tokio::time::Instant;

pub struct TokenBucket {
    capacity: f64,
    available: f64,
    refill_per_second: f64,
    updated_at: Instant,
}

impl TokenBucket {
    pub fn refill(&mut self, now: Instant) {
        let elapsed = now
            .saturating_duration_since(self.updated_at)
            .as_secs_f64();

        self.available = (
            self.available
                + elapsed * self.refill_per_second
        )
        .min(self.capacity);

        self.updated_at = now;
    }

    pub fn can_consume(&self, cost: f64) -> bool {
        self.available >= cost
    }

    pub fn try_consume(&mut self, cost: f64) -> bool {
        if !self.can_consume(cost) {
            return false;
        }

        self.available -= cost;

        true
    }
}
```

При создании bucket необходимо проверять:

```text
capacity > 0
refill_per_second > 0
cost > 0
cost <= capacity

Все значения конечны: не NaN и не Infinity.
```

Для обычного сетевого rate limiting точности `f64` достаточно. Если требуется абсолютно воспроизводимый виртуальный scheduler, можно использовать fixed-point арифметику.

### Fairness

Рекомендую **Deficit Round Robin (DRR)**.

```rust
pub struct ProviderLane {
    pub provider: ProviderId,

    pub queue: VecDeque<PendingRequest>,

    pub bucket: TokenBucket,

    pub deficit: u32,
    pub quantum: u32,

    pub in_flight: usize,
    pub max_in_flight: usize,

    pub blocked_until: Option<Instant>,
}
```

```rust
pub struct RequestScheduler {
    tx: tokio::sync::mpsc::Sender<SchedulerCommand>,
}
```

Scheduler реализуется как actor. Только одна задача владеет очередями, bucket-состояниями и счётчиками.

Это позволяет избежать распределённых блокировок и гонок при списании сразу нескольких лимитов.

### Псевдокод scheduler

```text
loop:
    process_new_requests()
    process_completed_requests()
    remove_cancelled_requests()

    now = monotonic_clock()

    refill(global_bucket)

    for lane in round_robin_order:
        refill(lane.bucket)

        if lane.queue.empty:
            lane.deficit = 0
            continue

        if lane.blocked_until > now:
            continue

        lane.deficit = min(
            lane.deficit + lane.quantum,
            MAX_DEFICIT
        )

        while lane.queue.not_empty:
            request = lane.queue.front()

            if global_concurrency_exhausted:
                break

            if lane.concurrency_exhausted:
                break

            if request.cost > lane.deficit:
                break

            if global_bucket.insufficient(request.cost):
                break

            if lane.bucket.insufficient(request.cost):
                break

            atomically:
                consume(global_bucket)
                consume(lane.bucket)
                reserve_concurrency()
                decrease_deficit()
                dequeue_request()

            dispatch(request)

    wait_for:
        new_request
        OR request_completion
        OR next_token_deadline
        OR cancellation
```

Важно не блокировать весь scheduler из-за временной недоступности одного провайдера.

### Пример локальной конфигурации

Значения иллюстративные, а не заявленные лимиты музыкальных сервисов.

```toml
[scheduler]
global_rps = 4.0
global_burst = 4
global_concurrency = 4
queue_capacity = 256

[scheduler.vk]
rps = 1.0
burst = 2
concurrency = 2
weight = 1

[scheduler.ymusic]
rps = 1.0
burst = 2
concurrency = 2
weight = 1
```

Фактические значения должны соответствовать опубликованным ограничениям API.

### Почему не только `governor`

`governor` — хороший готовый rate limiter, особенно для независимых ключей.

Однако в данном случае нужны:

- справедливое распределение глобальной ёмкости;
- несколько уровней лимитов;
- bounded queue;
- персональные cooldown;
- согласованный учёт in-flight запросов;
- динамическая отмена заданий.

Поэтому собственный небольшой actor-scheduler оправдан. `governor` можно использовать как альтернативу для более простой первой версии.

---

## 1.7. Ошибки, timeout, retry и backoff

### Иерархия ошибок

```rust
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("authorization required")]
    AuthorizationRequired,

    #[error("insufficient permissions")]
    Forbidden,

    #[error("provider requires user action")]
    UserActionRequired,

    #[error("rate limited")]
    RateLimited {
        retry_after: Option<Duration>,
    },

    #[error("request timed out")]
    Timeout,

    #[error("provider unavailable")]
    Unavailable,

    #[error("provider data changed")]
    RevisionConflict,

    #[error("unsupported operation")]
    Unsupported,

    #[error("invalid provider response")]
    InvalidResponse,

    #[error("operation result is unknown")]
    UnknownWriteOutcome,

    #[error("operation cancelled")]
    Cancelled,

    #[error(transparent)]
    Transport(#[from] TransportError),
}
```

```rust
#[derive(Debug, Error)]
pub enum SyncError {
    #[error(transparent)]
    Provider(#[from] ProviderError),

    #[error(transparent)]
    Storage(#[from] StorageError),

    #[error("snapshot is incomplete")]
    IncompleteSnapshot,

    #[error("sync plan is stale")]
    StalePlan,

    #[error("operation requires confirmation")]
    ConfirmationRequired,

    #[error("worker failed")]
    Worker(#[source] tokio::task::JoinError),

    #[error("synchronization cancelled")]
    Cancelled,
}
```

Публичные ошибки CDK остаются типизированными.

`anyhow::Error` используется в CLI, `main`, генераторах ассетов и build tooling, но не как основной контракт библиотеки.

### Матрица решений

| Ошибка | Автоматический retry | Действие |
|---|---:|---|
| DNS / временный transport failure | Да, для безопасных запросов | Backoff |
| Connect timeout | Да, если безопасно | Backoff |
| Read timeout | Условно | Проверить семантику операции |
| HTTP 429 | Да | Уважать `Retry-After` |
| HTTP 500/502/503/504 | Условно | Ограниченный retry |
| HTTP 400 | Нет | Ошибка запроса |
| HTTP 401 | Нет, пока не восстановлена авторизация | `AuthorizationRequired` |
| HTTP 403 | Нет | Проверка разрешений |
| VK требует CAPTCHA | Нет | Приостановить задание |
| HTTP 409/412 | Нет | Перечитать состояние, перепланировать |
| Неизвестный результат записи | Нет вслепую | Reconciliation |
| Некорректный JSON | Обычно нет | Диагностика совместимости |
| Cancellation | Нет | Завершить задание |

### Обработка CAPTCHA и 401/403

```text
Running
   │
   ├── Authorization expired
   ├── Provider verification required
   └── Insufficient permissions
            │
            ▼
       Persist checkpoint
            │
            ▼
       Pause account lane
            │
            ▼
       Notify user
            │
            ▼
       Official authorization /
       provider verification flow
            │
            ▼
       Validate authorization
            │
            ▼
       Refresh related snapshot
            │
            ▼
       Reconcile pending operations
```

При пользовательской проверке не следует организовывать автоматическое решение CAPTCHA или продолжать запросы в надежде, что ограничение исчезнет.

401 и 403 также нельзя безусловно трактовать одинаково: 403 может означать отсутствие права на конкретную операцию при действующей авторизации.

### Exponential backoff + Full Jitter

Формула:

\[
D_n=\min(D_{\max},D_0\cdot2^n)
\]

\[
Sleep_n \sim U(0,D_n)
\]

Пример:

| Попытка retry | Максимальная задержка |
|---:|---:|
| 1 | 500 мс |
| 2 | 1 с |
| 3 | 2 с |
| 4 | 4 с |
| 5 | 8 с |
| 6 | 16 с |

```rust
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_attempts: u32,

    pub initial_delay: Duration,
    pub max_delay: Duration,

    pub request_timeout: Duration,

    pub total_budget: Duration,
}
```

```rust
impl RetryPolicy {
    pub fn max_backoff(
        &self,
        retry_index: u32,
    ) -> Duration {
        let factor = 1_u32
            .checked_shl(retry_index.min(31))
            .unwrap_or(u32::MAX);

        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }
}
```

Здесь `unwrap_or` — безопасное задание fallback, а не потенциально аварийный `unwrap()`.

### Псевдокод retry

```text
attempt = 0
deadline = now + total_budget

loop:
    check cancellation
    check overall deadline

    acquire scheduler permit

    result = execute_with_attempt_timeout()

    release concurrency permit

    if success:
        return result

    decision = classify(error, operation_semantics)

    if decision == DO_NOT_RETRY:
        return error

    if decision == RECONCILE:
        return UnknownWriteOutcome

    if attempts_exhausted:
        return RetryBudgetExceeded

    delay = random(
        0,
        min(max_delay, initial_delay * 2^attempt)
    )

    if retry_after exists:
        delay = max(delay, retry_after)

    if delay exceeds remaining budget:
        return DeferredUntil

    sleep_cancellable(delay)

    attempt += 1
```

Ключевые свойства:

- повторный запрос снова проходит rate limiter;
- permit исполнения не удерживается во время backoff;
- используется общий deadline;
- retry не применяется рекурсивно на нескольких уровнях;
- большой `Retry-After` превращается в отложенное задание, а не в нарушение ожидания сервиса.

---

## 1.8. Идемпотентность и журналирование

### Главный distributed-systems компромисс

Локальное приложение не может гарантировать exactly-once выполнение удалённой операции, если удалённый сервис не предоставляет соответствующего протокола.

Реалистичная гарантия:

> Durable intent + at-least-once delivery только для безопасно повторяемых операций + reconciliation для получения требуемого итогового состояния.

### Операции должны описывать желаемое состояние

Плохо:

```rust
ToggleLike {
    track_id: TrackKey,
}
```

Хорошо:

```rust
SetLiked {
    track_id: TrackKey,
    desired: bool,
}
```

Повторный `ToggleLike` может вернуть исходное состояние. Повторный `SetLiked(true)` семантически идемпотентен, если адаптер поддерживает соответствующую операцию или безопасно реализует её через проверку состояния.

### Структура операции

```rust
pub struct PlannedOperation {
    pub id: OperationId,

    pub account: AccountKey,

    pub kind: OperationKind,

    pub precondition: Option<Precondition>,

    pub depends_on: Vec<OperationId>,

    pub risk: OperationRisk,
}
```

```rust
pub enum OperationRisk {
    Additive,
    Reversible,
    Destructive,
}
```

### Operation ID

```text
operation_id = BLAKE3(
    canonical_encode(
        sync_intent_id,
        account,
        base_checkpoint,
        operation_kind,
        destination_entity,
        desired_state,
        occurrence_identity
    )
)
```

`sync_intent_id` создаётся один раз для логического задания и сохраняется при его восстановлении.

Нельзя строить ключ только из пары `(track_id, desired_state)`: пользователь может удалить композицию, а затем через несколько недель захотеть добавить её снова.

### Состояния журнала

```rust
pub enum JournalState {
    Planned,

    Executing {
        attempt: u32,
    },

    Confirmed,

    AlreadySatisfied,

    Unknown,

    Failed,

    Cancelled,
}
```

```text
              Planned
                 │
                 ▼
              Executing
              /   |   \
             /    |    \
            ▼     ▼     ▼
      Confirmed Failed Unknown
                          │
                          ▼
                      Reconcile
                      /       \
                     ▼         ▼
               Confirmed     Planned
```

### Псевдокод выполнения

```text
transaction:
    persist operation
    mark operation Executing
commit

result = provider.apply(operation)

if confirmed:
    transaction:
        persist receipt
        mark Confirmed
    commit

else if outcome uncertain:
    transaction:
        mark Unknown
    commit

else:
    persist failure
```

После аварийного завершения приложения:

```text
for operation in journal where state in (
    Executing,
    Unknown
):
    current = fetch_relevant_remote_state()

    if desired_state_already_present:
        mark Confirmed

    else if preconditions_still_valid
         and operation_is_safe_to_repeat:
        mark Planned

    else:
        require_reconciliation_or_confirmation()
```

Особенно важно для:

- создания плейлистов;
- добавления треков в плейлисты с дубликатами;
- перемещения элементов;
- удаления плейлистов;
- частично применённых batch-запросов.

---

## 1.9. Локальное хранилище

Рекомендую `rusqlite` с `bundled` SQLite.

### Почему не обязательно SQLx

| Критерий | rusqlite | SQLx |
|---|---|---|
| Простота SQLite-only архитектуры | Высокая | Средняя |
| Native async API | Нет | Да |
| Контроль единственного writer | Простой | Требует настройки |
| Кросс-компиляция | Предсказуемая с bundled | Хорошая, но сложнее |
| Compile-time SQL checking | Нет | Есть |

Для локального приложения я бы выбрал SQLite actor с единственным writer.

```text
Async tasks
    │
    ▼
Bounded mpsc channel
    │
    ▼
SQLite worker thread
    │
    ▼
rusqlite::Connection
    │
    ▼
oneshot response
```

```rust
pub enum StorageCommand {
    LoadSnapshot {
        id: SnapshotId,
        reply: oneshot::Sender<
            Result<AccountSnapshot, StorageError>,
        >,
    },

    SaveSnapshot {
        snapshot: Box<AccountSnapshot>,
        reply: oneshot::Sender<
            Result<SnapshotId, StorageError>,
        >,
    },

    SaveJournalEntry {
        entry: JournalEntry,
        reply: oneshot::Sender<
            Result<(), StorageError>,
        >,
    },

    Shutdown,
}
```

SQLite connection создаётся внутри выделенного потока. Этот поток получает команды через `blocking_recv()`.

Рекомендуемые настройки:

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 5000;
```

`FULL` предпочтителен для журнала операций, поскольку важнее восстановление после сбоя, чем максимальная скорость записи.

Сетевые запросы никогда не выполняются внутри SQLite-транзакции.

---

## 1.10. Крейты подсистемы ядра

Ниже — совместимые ориентировочные линии версий, а не утверждение о последних доступных релизах. Конкретные patch-версии необходимо зафиксировать в `Cargo.lock` и проверить общей CI-матрицей.

| Крейт | Версия | Назначение |
|---|---:|---|
| `tokio` | `1.44` | Runtime, timers, channels |
| `tokio-util` | `0.7` | CancellationToken |
| `async-trait` | `0.1` | Объектобезопасные async traits |
| `reqwest` | `0.12` | HTTP |
| `serde` | `1.0` | Сериализация |
| `serde_json` | `1.0` | JSON DTO |
| `thiserror` | `2.0` | Типизированные ошибки |
| `anyhow` | `1.0` | Ошибки оболочки |
| `tracing` | `0.1` | Structured logging |
| `tracing-subscriber` | `0.3` | Настройка логирования |
| `rusqlite` | `0.32` | SQLite |
| `uuid` | `1` | Job и account IDs |
| `blake3` | `1` | Детерминированные идентификаторы |
| `rand` | `0.9` | Full jitter |
| `secrecy` | `0.10` | Защищённые типы чувствительных значений |
| `keyring` | `3` | Desktop-системные хранилища |
| `time` | `0.3` | UTC-время слепков и журнала |
| `governor` | `0.8` | Опциональная реализация rate limiting |

---

# 2. Движок слепков, DiffEngine и FuzzyMatcher

## 2.1. Модель данных `AccountSnapshot`

### Основной принцип

Snapshot является **неизменяемым представлением наблюдаемого состояния аккаунта в определённый момент времени**.

После сохранения snapshot не редактируется. Любое изменение порождает новую версию.

Это позволяет:

- воспроизводить планы синхронизации;
- строить историю;
- выполнять аудит;
- восстанавливаться после сбоев;
- вычислять rollback;
- тестировать алгоритмы на сохранённых данных.

### Идентификаторы

```rust
#[derive(
    Debug, Clone, Copy, PartialEq,
    Eq, PartialOrd, Ord, Hash,
    Serialize, Deserialize,
)]
pub struct SnapshotId(pub [u8; 32]);
```

```rust
#[derive(
    Debug, Clone, PartialEq, Eq,
    PartialOrd, Ord, Hash,
    Serialize, Deserialize,
)]
pub struct TrackKey {
    pub provider: ProviderId,
    pub remote_id: String,
}
```

Если идентификатор трека уникален только в рамках аккаунта или некоторого пространства имён, область уникальности также включается в `TrackKey`.

### Метаданные композиции

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub key: TrackKey,

    pub title: String,

    pub artists: Vec<ArtistCredit>,

    pub album: Option<AlbumMetadata>,

    pub duration_ms: Option<u32>,

    pub isrc: Option<String>,

    pub version: TrackVersion,

    pub explicit: Option<bool>,

    pub available: bool,
}
```

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistCredit {
    pub name: String,

    pub provider_artist_id: Option<String>,

    pub role: ArtistRole,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum ArtistRole {
    Primary,
    Featured,
    Remixer,
    Other,
    Unknown,
}
```

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackVersion {
    Studio,
    Live,
    Acoustic,
    Instrumental,
    RadioEdit,
    Extended,
    Remix {
        remixer: Option<String>,
    },
    Remastered {
        year: Option<u16>,
    },
    Unknown,
}
```

Критически важно не потерять семантическую версию записи при нормализации.

```text
Song
Song (Live)
Song (Acoustic)
Song (Remix)
Song (Instrumental)
```

Это потенциально пять разных записей, а не просто пять вариантов написания одного названия.

---

## 2.2. Плейлисты, порядок и дубликаты

Распространённая ошибка — представить плейлист как:

```rust
HashSet<TrackKey>
```

Такая модель теряет:

- порядок;
- повторения;
- позицию;
- принадлежность конкретного экземпляра трека.

Правильная модель:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistEntry {
    pub occurrence_id: OccurrenceId,

    pub track: TrackKey,

    pub added_at: Option<time::OffsetDateTime>,
}
```

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    pub key: PlaylistKey,

    pub revision: Option<RemoteRevision>,

    pub title: String,

    pub description: Option<String>,

    pub entries: Vec<PlaylistEntry>,

    pub visibility: PlaylistVisibility,
}
```

Если провайдер предоставляет устойчивый ID элемента плейлиста, используется он.

Если такого ID нет, CDK создаёт локальную идентичность экземпляра и пытается перенести её между последовательными слепками посредством выравнивания последовательностей.

Например:

```text
OLD:

A B A C D

NEW:

A A C D
```

Здесь необходимо различать два экземпляра `A`. При неоднозначности нельзя выдавать искусственно созданное соответствие за гарантированно правильное.

### Principal trade-off

Для одинаковых дубликатов иногда невозможно восстановить истинную историю перемещения. В таком случае важнее воспроизвести итоговую последовательность, чем угадать, какой именно экземпляр был перемещён.

---

## 2.3. Итоговая модель слепка

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub id: SnapshotId,

    pub schema_version: u32,

    pub account: AccountKey,

    pub parents: Vec<SnapshotId>,

    pub captured_at: time::OffsetDateTime,

    pub content_hash: ContentHash,

    pub remote_revision: Option<RemoteRevision>,

    pub completeness: SnapshotCompleteness,

    pub tracks: BTreeMap<TrackKey, Track>,

    pub likes: Vec<TrackKey>,

    pub playlists: BTreeMap<PlaylistKey, Playlist>,
}
```

### Почему `BTreeMap`, а не `HashMap`

Для основного persisted-представления важна детерминированность.

| Свойство | HashMap | BTreeMap |
|---|---|---|
| Средний lookup | O(1) | O(log n) |
| Упорядоченная итерация | Нет | Да |
| Детерминированное формирование diff | Требует сортировки | Естественно |
| Детерминированная сериализация | Требует дополнительных мер | Проще |

Для временных индексов поиска и membership-проверок вполне можно использовать `HashMap` и `HashSet`.

### Полнота слепка

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotCompleteness {
    pub likes: Coverage,

    pub playlist_index: Coverage,

    pub playlist_entries: BTreeMap<
        PlaylistKey,
        Coverage,
    >,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Coverage {
    Complete,
    Partial,
    Unsupported,
    Unknown,
}
```

Это один из важнейших механизмов защиты данных пользователя.

Предположим:

```text
До синхронизации:  12 000 лайков
Получено страниц:  3 из 12
В новом snapshot:   3 000 лайков
```

Без проверки полноты DiffEngine может ошибочно запланировать удаление 9 000 композиций.

**Неполный слепок не может быть основанием для вывода об удалении отсутствующих сущностей.**

---

## 2.4. Детерминированность и версионирование

Разделим два понятия:

- `content_hash` — хеш нормализованного содержимого;
- `snapshot_id` — идентификатор конкретной версии истории.

```text
content_hash = BLAKE3(
    canonical_content_encoding
)

snapshot_id = BLAKE3(
    schema_version
    + account
    + canonical_parent_ids
    + content_hash
    + canonical_observation_metadata
)
```

Для canonical encoding необходимо зафиксировать:

- порядок полей;
- порядок ключей;
- кодировку строк;
- представление чисел;
- формат времени;
- обработку `None`;
- алгоритм и версию сериализации.

Не стоит считать произвольную сериализацию JSON автоматически канонической.

Важный нюанс: повторный запрос аккаунта с тем же содержимым может иметь другой `captured_at`, но тот же `content_hash`.

Это позволяет дедуплицировать содержимое истории, сохраняя отдельные факты наблюдения.

---

## 2.5. Таблица связей VK ↔ Ymusic

Прямое соответствие:

```rust
HashMap<VkTrackId, YmusicTrackId>
```

недостаточно.

Возможны:

- несколько изданий одной записи;
- переиздание альбома;
- альтернативная версия;
- локальный дубликат;
- неоднозначный кандидат;
- ручное пользовательское решение;
- недоступность одного из вариантов.

### Модель связи

```rust
#[derive(Debug, Clone