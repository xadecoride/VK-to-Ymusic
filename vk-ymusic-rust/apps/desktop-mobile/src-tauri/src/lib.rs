//! Команды Tauri: тонкая обёртка над CDK. Вся логика - в CDK.
//!
//! Авторизация без ручных действий: пользователь
//! входит в сервис в окне WebView приложения, приложение забирает
//! cookie сессии из этого окна и само проверяет доступ:
//! - YouTube Music: cookie SAPISID, SAPISIDHASH считается на лету;
//! - VK: cookie remixsid, web-токен минтится автоматически.

use std::collections::{HashMap, HashSet};

use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use vk_ymusic_cdk::config::EngineConfig;
use vk_ymusic_cdk::domain::account::AccountKey;
use vk_ymusic_cdk::engine::SyncEngine;
use vk_ymusic_cdk::matching::FuzzyMatcher;
use vk_ymusic_cdk::provider::vk::VkProvider;
use vk_ymusic_cdk::provider::youtube::YoutubeMusicProvider;
use vk_ymusic_cdk::provider::ProviderId;
use vk_ymusic_cdk::storage::SqliteStore;

pub struct AppState {
    pub engine: SyncEngine,
}

const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";

fn dummy_account(provider: ProviderId) -> AccountKey {
    AccountKey {
        provider,
        local_id: uuid::Uuid::new_v4(),
    }
}

fn youtube_file(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не задан каталог данных приложения: {e}"))?;
    Ok(dir.join("youtube_session.json"))
}

fn vk_file(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не задан каталог данных приложения: {e}"))?;
    Ok(dir.join("vk_session.json"))
}

fn write_json(app: &AppHandle, name: &str, value: &serde_json::Value) -> Result<(), String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Не задан каталог данных приложения: {e}"))?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(name), serde_json::to_string_pretty(value).unwrap())
        .map_err(|e| e.to_string())
}

/// Собирает cookie из окна WebView по доменам (httpOnly доступны).
fn collect_cookies(window: &WebviewWindow, domains: &[&str]) -> Result<String, String> {
    let cookies = window
        .cookies()
        .map_err(|e| format!("Не удалось прочитать cookie из окна входа: {e}"))?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut parts: Vec<String> = Vec::new();
    for cookie in cookies {
        let domain = cookie.domain().unwrap_or_default();
        // Пустой домен = host-only cookie текущего окна входа: их тоже берём,
        // окно выделено под один сервис, лишнего там почти нет.
        if !domain.is_empty() && !domains.iter().any(|d| domain.contains(d)) {
            continue;
        }
        let name = cookie.name().to_owned();
        if seen.insert(name.clone()) {
            parts.push(format!("{}={}", name, cookie.value()));
        }
    }
    Ok(parts.join("; "))
}

async fn youtube_status(app: &AppHandle) -> serde_json::Value {
    let path = match youtube_file(app) {
        Ok(p) => p,
        Err(e) => return json!({"loggedIn": false, "name": null, "message": e}),
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(_) => {
            return json!({
                "loggedIn": false, "name": null,
                "message": "Не выполнен вход. Нажмите «Войти» на карточке YouTube Music."
            })
        }
    };
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let cookie = value.get("cookie").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("cookie".into(), cookie);
    headers.insert(
        "user-agent".into(),
        value
            .get("user_agent")
            .and_then(|v| v.as_str())
            .unwrap_or(BROWSER_UA)
            .to_owned(),
    );
    let yt = YoutubeMusicProvider::new(dummy_account(ProviderId::YoutubeMusic), headers);
    match yt.account_name().await {
        Ok(Some(name)) => json!({"loggedIn": true, "name": name.clone(), "message": format!("Вы вошли как {name}")}),
        Ok(None) => json!({"loggedIn": false, "name": null, "message": "Сохранённые cookie не авторизуют. Войдите заново кнопкой на карточке."}),
        Err(e) => json!({"loggedIn": false, "name": null, "message": format!("Проверка YouTube Music не пройдена: {e}")}),
    }
}

async fn vk_status(app: &AppHandle) -> serde_json::Value {
    let path = match vk_file(app) {
        Ok(p) => p,
        Err(e) => return json!({"loggedIn": false, "name": null, "message": e}),
    };
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(_) => {
            return json!({
                "loggedIn": false, "name": null,
                "message": "Не выполнен вход. Нажмите «Войти» на карточке ВКонтакте."
            })
        }
    };
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let cookie = value.get("cookie").and_then(|v| v.as_str()).unwrap_or_default().to_owned();
    let vk = VkProvider::new(dummy_account(ProviderId::Vk), cookie);
    match vk.profile_name().await {
        Ok(Some(name)) if !name.is_empty() => {
            json!({"loggedIn": true, "name": name.clone(), "message": format!("Вы вошли как {name}")})
        }
        Ok(_) => json!({"loggedIn": false, "name": null, "message": "Сохранённые cookie не авторизуют. Войдите заново кнопкой на карточке."}),
        Err(e) => json!({"loggedIn": false, "name": null, "message": format!("Проверка VK не пройдена: {e}")}),
    }
}

/// Статус обеих сессий по сохранённым cookie.
#[tauri::command]
async fn session_status(app: AppHandle) -> Result<serde_json::Value, String> {
    let yt = youtube_status(&app).await;
    let vk = vk_status(&app).await;
    Ok(json!({"youtube": yt, "vk": vk}))
}

fn login_window(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    app.get_webview_window(label)
        .ok_or_else(|| "Окно входа не открыто. Сначала нажмите «Войти» и завершите вход в нём, окно не закрывайте.".to_owned())
}

/// Забирает cookie YouTube из окна входа, сохраняет и проверяет сессию.
#[tauri::command]
async fn grab_youtube_cookies(app: AppHandle) -> Result<serde_json::Value, String> {
    let window = login_window(&app, "login-youtube")?;
    let cookie = collect_cookies(&window, &["youtube.com", "google.com", "youtu.be"])?;
    if !cookie.contains("__Secure-3PAPISID=") && !cookie.contains("SAPISID=") {
        return Err(
            "В окне ещё нет входа в Google (нет cookie SAPISID). Войдите в аккаунт в открывшемся окне и нажмите кнопку ещё раз."
                .into(),
        );
    }
    write_json(
        &app,
        "youtube_session.json",
        &json!({"cookie": cookie.clone(), "user_agent": BROWSER_UA}),
    )?;

    let mut headers: HashMap<String, String> = HashMap::new();
    headers.insert("cookie".into(), cookie);
    headers.insert("user-agent".into(), BROWSER_UA.into());
    let yt = YoutubeMusicProvider::new(dummy_account(ProviderId::YoutubeMusic), headers);
    match yt.account_name().await {
        Ok(Some(name)) => Ok(json!({
            "loggedIn": true, "name": name.clone(),
            "message": format!("Вы вошли в YouTube Music как {name}. Cookie сохранены.")
        })),
        Ok(None) => Err(
            "Cookie забраны, но сервер не подтвердил вход. Проверьте, что в окне выполнен вход именно в тот аккаунт, и нажмите ещё раз."
                .into(),
        ),
        Err(e) => Err(format!("Проверка YouTube Music не пройдена: {e}")),
    }
}

/// Забирает cookie VK из окна входа, сохраняет и проверяет сессию
/// (web-токен минтится из cookie автоматически внутри CDK).
#[tauri::command]
async fn grab_vk_cookies(app: AppHandle) -> Result<serde_json::Value, String> {
    let window = login_window(&app, "login-vk")?;
    let cookie = collect_cookies(&window, &["vk.ru", "vk.com"])?;
    if !cookie.contains("remixsid=") {
        return Err(
            "В окне ещё нет входа во ВКонтакте (нет remixsid). Войдите в аккаунт в открывшемся окне и нажмите кнопку ещё раз."
                .into(),
        );
    }
    write_json(&app, "vk_session.json", &json!({"cookie": cookie.clone()}))?;

    let vk = VkProvider::new(dummy_account(ProviderId::Vk), cookie);
    match vk.profile_name().await {
        Ok(Some(name)) if !name.is_empty() => Ok(json!({
            "loggedIn": true, "name": name.clone(),
            "message": format!("Вы вошли во ВКонтакте как {name}. Cookie сохранены, токен обновляется автоматически.")
        })),
        Ok(_) => Err(
            "Cookie забраны, но VK не подтвердил сессию. Проверьте вход в окне и нажмите ещё раз."
                .into(),
        ),
        Err(e) => Err(format!("Проверка VK не пройдена: {e}")),
    }
}

/// Открывает окно входа внутри приложения (штатный логин сервиса).
#[tauri::command]
async fn open_login_window(app: AppHandle, provider: String) -> Result<serde_json::Value, String> {
    let (label, url, title) = match provider.as_str() {
        "youtube" => (
            "login-youtube",
            "https://music.youtube.com",
            "Вход в YouTube Music",
        ),
        "vk" => ("login-vk", "https://vk.com", "Вход во ВКонтакте"),
        other => return Err(format!("Неизвестный провайдер: {other}")),
    };

    if let Some(window) = app.get_webview_window(label) {
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(json!({"opened": true, "message": "Окно входа уже открыто. Войдите в аккаунт, затем нажмите «Я вошёл, забрать куки»."}));
    }

    WebviewWindowBuilder::new(&app, label, WebviewUrl::External(url.parse().map_err(|e: url::ParseError| e.to_string())?))
        .title(title)
        .inner_size(1100.0, 820.0)
        .build()
        .map_err(|e| format!("Не удалось открыть окно входа: {e}"))?;

    Ok(json!({
        "opened": true,
        "message": "Откроется окно входа. Войдите в аккаунт там, затем вернитесь и нажмите «Я вошёл, забрать куки». Окно входа не закрывайте до нажатия."
    }))
}

/// Синхронизация VK -> YouTube Music: читает обе медиатеки через CDK,
/// ищет треки, ставит лайки, шлёт события прогресса в UI.
#[tauri::command]
async fn start_sync(
    app: AppHandle,
    state: State<'_, AppState>,
    direction: String,
) -> Result<serde_json::Value, String> {
    if direction != "vk-to-youtube" {
        return Ok(json!({
            "started": false,
            "direction": direction,
            "message": "Сейчас реализовано направление VK в YouTube Music. Обратное и двустороннее - следующими шагами."
        }));
    }

    // Сессии из сохранённых cookie.
    let yt_path = youtube_file(&app)?;
    let yt_raw = std::fs::read_to_string(&yt_path)
        .map_err(|_| "Сначала войдите в YouTube Music на карточке выше.".to_owned())?;
    let yt_value: serde_json::Value = serde_json::from_str(&yt_raw).unwrap_or_default();
    let mut yt_headers: HashMap<String, String> = HashMap::new();
    yt_headers.insert(
        "cookie".into(),
        yt_value.get("cookie").and_then(|v| v.as_str()).unwrap_or_default().to_owned(),
    );
    yt_headers.insert(
        "user-agent".into(),
        yt_value.get("user_agent").and_then(|v| v.as_str()).unwrap_or(BROWSER_UA).to_owned(),
    );

    let vk_path = vk_file(&app)?;
    let vk_raw = std::fs::read_to_string(&vk_path)
        .map_err(|_| "Сначала войдите во ВКонтакте на карточке выше.".to_owned())?;
    let vk_value: serde_json::Value = serde_json::from_str(&vk_raw).unwrap_or_default();
    let vk_cookie = vk_value.get("cookie").and_then(|v| v.as_str()).unwrap_or_default().to_owned();

    let vk_provider = std::sync::Arc::new(VkProvider::new(dummy_account(ProviderId::Vk), vk_cookie));
    let yt_provider = std::sync::Arc::new(YoutubeMusicProvider::new(
        dummy_account(ProviderId::YoutubeMusic),
        yt_headers,
    ));
    let providers: Vec<std::sync::Arc<dyn vk_ymusic_cdk::provider::MusicProvider>> = vec![
        vk_provider as std::sync::Arc<dyn vk_ymusic_cdk::provider::MusicProvider>,
        yt_provider as std::sync::Arc<dyn vk_ymusic_cdk::provider::MusicProvider>,
    ];
    let engine = SyncEngine::new(
        providers,
        state.engine.store_arc(),
        FuzzyMatcher::default(),
        EngineConfig::default(),
    );

    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let app_forward = app.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(progress) = rx.recv().await {
            let _ = app_forward.emit("sync-progress", &progress);
        }
    });

    let report = engine
        .migrate_vk_to_youtube(tx, tokio_util::sync::CancellationToken::new())
        .await
        .map_err(|e| e.to_string())?;

    let message = format!(
        "Готово: лайкнуто {}, вариантов {}, уже было {}, не найдено {}, спорных {}, ошибок {}",
        report.liked,
        report.variant_matched,
        report.already_liked,
        report.not_found,
        report.ambiguous,
        report.errors
    );
    Ok(json!({
        "started": true,
        "direction": direction,
        "report": report,
        "message": message
    }))
}

/// Заглушка инициализации движка в каталоге данных приложения.
fn build_engine(app: &tauri::App) -> SyncEngine {
    let data_dir = app.path().app_data_dir().expect("app data dir");
    std::fs::create_dir_all(&data_dir).ok();
    let store = SqliteStore::open(&data_dir.join("vk-ymusic.db"))
        .expect("open sqlite store");

    // TODO: зарегистрировать VkProvider / YoutubeMusicProvider
    // с сохранёнными cookie-сессиями (youtube_session.json / vk_session.json).
    SyncEngine::new(
        vec![],
        std::sync::Arc::new(store),
        FuzzyMatcher::default(),
        EngineConfig::default(),
    )
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_store::Builder::default().build())
        .setup(|app| {
            let engine = build_engine(app);
            app.manage(AppState { engine });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            session_status,
            grab_youtube_cookies,
            grab_vk_cookies,
            open_login_window,
            start_sync
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
