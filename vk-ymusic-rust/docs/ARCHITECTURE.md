# vk-ymusic (Rust) - инженерный документ

> Фундамент архитектуры: отчёт `gpt-6.3-astra` (high thinking, через Zo MCP)
> в `docs/subagent-gpt-6.3-astra-report.md`. Ниже - синтез и практические
> каркасы, реализованные в этом репозитории.

## 1. Архитектурные решения (синтез)

| Решение | Значение | Обоснование |
|---|---|---|
| Форма | **Local-First + Hexagonal (Ports & Adapters) + Functional Core / Imperative Shell** | Вся бизнес-логика - в `vk-ymusic-cdk`; UI ничего не знает о сети; CDK ничего не знает о Tauri/WebView |
| Runtime | **tokio (single runtime)**, structured concurrency (`JoinSet`, `CancellationToken`, `try_join!`) | Контролируемый жизненный цикл задач, отмена, никаких вложенных `block_on` |
| HTTP | `reqwest` + `rustls` (единый TLS на всех платформах, предсказуемый в CI и на Android) | Без зависимостей от системного OpenSSL |
| Хранилище | `rusqlite` (bundled) в выделенном SQLite-акторе с единственным writer, WAL, `synchronous=FULL` | Транзакционность; нет сложности async-DB |
| Секреты | OS Keyring / Keychain / Credential Manager / Android Keystore через `keyring` + `secrecy` | Cookie/токены никогда не попадают в SQLite, логи, IPC, слепки |
| Rate limiting | Собственный **actor-планировщик**: token bucket (global + per-provider) + fair scheduling (DRR), in-flight semaphore | Нужна справедливость между VK и YouTubeом, очереди, cooldown |
| Retry | Exponential backoff + **full jitter**, общий бюджет, `Retry-After`, кооперативная отмена | Не держим permit во время backoff; большой retry-after → отложенное задание |
| Модель операций | **Желаемое состояние** (`SetLiked{desired}`), а не toggle; операции с idempotency-ключом | Повторное применение безвредно |
| Журнал | Durable intent + at-least-once + **reconciliation** для Unknown | Exactly-once на удалённых сервисах недостижим без их протокола |
| UI | **Tauri 2** (Desktop + Android), WRY WebView, тонкий TS-фронтенд | Единая кодовая база, WebView для входа, современные бандлеры |
| Матчинг | Многоступенчатый: normalize → tokenize → взвешенный скор (Jaccard + артисты) → ±3с | Псевдокод и реализация в `matching/` |

Ключевые компромиссы:
- **dynamic dispatch (`Arc<dyn MusicProvider>`)** вместо generic-параметров - расширяемость, mock-тесты, мультиаккаунтность;
- **не встраивать приватные клиентские секреты** в бинарники - при наличии официального OAuth использовать Authorization Code + PKCE с системным браузером; приватная cookie-эмуляция поддерживается как опция, но официальные пути аутентификации - приоритет;
- **HTTP-редиректы отключены** (`Policy::none()`) - чистый контроль статусов;
- **capability-модель** на провайдерах, чтобы ядро не обещало то, чего нет у API.

## 2. Схема работы с cookie и WebView

### 2.1. Процесс входа (только WebView и cookie)

Ручного копирования чего-либо не требуется. Единственный путь входа:

```text
Кнопка «Войти» на карточке сервиса
        |
        v
Окно WebView приложения (music.youtube.com или vk.com)
        |
        |  пользователь входит в аккаунт штатно:
        |  логин, пароль, двухфакторка - глазами сам
        v
Кнопка «Я вошёл, забрать куки»
        |
        v
window.cookies() в Tauri - все httpOnly cookie окна входа
        |
        +--> YouTube Music: cookie SAPISID -> SAPISIDHASH на лету
        |    -> проверка InnerTube account/account_menu -> имя аккаунта
        |
        +--> VK: cookie remixsid -> POST login.vk.ru/?act=web_token
             -> web-токен (около 18 минут), при error_code 5 минтится
                заново из тех же cookie автоматически
        |
        v
Сохранение cookie-сессии в каталоге данных приложения
(файлы youtube_session.json / vk_session.json, вне репозитория)
```

Сессии проверяются при каждом старте приложения. Cookie VK живут
неделями, YouTube - месяцами; когда сервер перестаёт принимать
сессию, достаточно повторить вход в окне.

### 2.2. Минимальные идентификаторы сессий

| Сервис | Ключевые cookie | Как используется |
|---|---|---|
| VK | `remixsid` (httpOnly, домены .vk.ru/.vk.com) | POST `login.vk.ru/?act=web_token` (`version=1&app_id=6287487`, Origin https://vk.ru) -> web-токен; вызовы `web.api.vk.ru/method/*` с `client_id=6287487`; при капче - остановка и действие пользователя |
| YouTube Music | `SAPISID`, `__Secure-3PAPISID`, `SID` | SAPISIDHASH пересчитывается из SAPISID на каждый запрос; проверка - InnerTube `youtubei/v1/account/account_menu` |

### 2.3. Безопасность

- Cookie - только в secure storage; класс `secrecy::SecretString` при хранении в памяти;
- В SQLite - только метаданные аккаунта (id, имя, ревизии, ссылки на секреты);
- Слепки экспортируются зашифрованными (AES-GCM, ключ из системного хранилища).

## 3. Дизайн UI/UX (спецификация)

### 3.1. Токены

```text
Тёмная тема:
  bg         #0E0F13   surface #16181F   surface-2 #1F222B
  text       #F2F3F5   text-dim #9AA0AE
  accent VK  #0077FF   accent YM #FC3F1D
  success    #33BE6D   warning #F4A100   danger #E64646
Светлая тема:
  bg #F7F8FA  surface #FFFFFF  text #1A1B1E  text-dim #6B7080
Радиус: 12px (карточки), 8px (кнопки)
Типографика: Inter / system-ui; 13-15px body, 20px title
```

### 3.2. Экраны

**1. Hub аккаунтов** (Desktop: сетка 2 карточек; Android: вертикальный список)

```text
┌─────────────────────────────────────────────┐
│  ВКонтакте                      [Войти / ⚙] │
│  ● Статус: авторизован                      │
│  Даниил Калинин · 2 147 треков · 12 плейлистов │
├─────────────────────────────────────────────┤
│  YouTube Music                   [Войти / ⚙] │
│  ● Статус: требуется перелогин               │
│  -                                            │
└─────────────────────────────────────────────┘
```

**2. Синхронизация / Diff**

```text
Направление: (•) VK → YM   ( ) YM → VK   ( ) двусторонняя
Опции: [пропустить удаления] [проверять длительность ±3с]

Предпросмотр изменений:
  + 125 лайков   − 3 лайка   + 4 плейлиста   …  (кнопка «Сначала покажи»)

[Создать план]  →  [Подтвердить и запустить]
```

**3. Live-прогресс**

```text
Применяю: 43/125
██████████░░░░░░░░░░ 34%
Сейчас: Imagine Dragons - Bones (VK → YM) ✓
Последние: … 2 ошибки → «Показать детали»
Спорные совпадения: 7 → [Решить]
```

**4. Менеджер слепков**

```text
Версия 2026-12-13 21:04  (2 147 треков)   [Экспорт .snap]
Версия 2026-12-10 09:11  (2 090 треков)   [Сравнить] [Откат]
Импорт слепка: [Файл] [WebDAV] [QR]
```

### 3.3. Сценарии

- **Первый запуск**: онбординг → вход VK (WebView) → вход YouTube (WebView) → показ «что найдено» → sync.
- **Спорное совпадение**: в live-прогрессе модалка с топ-3 кандидатами (обложка, длительность, схожесть) → выбор/пропуск.
- **Межустройственный перенос**: экспорт `.snap` (зашифрован) → импорт на втором устройстве через файл/QR.

## 4. Структура репозитория

```text
vk-ymusic-rust/
├── Cargo.toml                       # workspace
├── crates/vk-ymusic-cdk/            # ядро (lib, serverless)
│   └── src/
│       ├── lib.rs  config.rs  error.rs  engine.rs
│       ├── domain/    (account, track, playlist, operation)
│       ├── provider/  (mod, capabilities, vk, ymusic)
│       ├── transport/ (http, auth, scheduler, retry)
│       ├── snapshot/  (model, diff, history)
│       ├── matching/  (normalize, score)
│       └── storage/   (sqlite)
├── apps/desktop-mobile/src-tauri/   # Tauri 2 обёртка (Desktop+Android)
├── docs/subagent-gpt-6.3-astra-report.md
└── .github/workflows/build-all.yml  # 6 форматов пакетов
```

## 5. Сборка (6 форматов)

| Платформа | Формат | Инструмент |
|---|---|---|
| Linux | `.AppImage` / `.deb` / `.rpm` | `tauri build --bundles appimage,deb,rpm` |
| macOS | `.dmg` (universal aarch64+x86_64) | `tauri build --target universal-apple-darwin --bundles app,dmg` + подпись/notarize |
| Windows | `.exe` NSIS | `tauri build --bundles nsis` |
| Android | `.apk` | `tauri android build --apk` (NDK) |

CI: `.github/workflows/build-all.yml` (workflow_dispatch + теги v*). Подпись вносится через секреты репозитория (`APPLE_CERT`, `APPLE_NOTARY`, `WINDOWS_CERT` - шаги помечены TODO-комментариями).

## 6. Маршрут развития

1. Заполнить `VkProvider::fetch_snapshot` / `apply_ops` и `YoutubeMusicProvider` (документированные интерфейсы сервисов).
2. Подключить `AuthorizationBroker` (WebView-вход и забор cookie из окна).
3. UI-фронтенд (Vite + лёгкий веб-слой), команды Tauri.
4. Журнал операций + reconciliation по `Unknown`.
5. Шифрование экспортируемых слепков (AES-GCM).
