//! Команды Tauri: тонкая обёртка над CDK. Вся логика — в CDK.
//!
//! Авторизация — только через cURL, как в рабочем Python-скрипте:
//! YouTube Music — заголовки запроса с music.youtube.com,
//! VK — access_token из запроса eventHub.getToken.

use serde_json::json;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};
use vk_ymusic_cdk::config::EngineConfig;
use vk_ymusic_cdk::domain::account::AccountKey;
use vk_ymusic_cdk::engine::SyncEngine;
use vk_ymusic_cdk::matching::FuzzyMatcher;
use vk_ymusic_cdk::provider::vk::VkProvider;
use vk_ymusic_cdk::provider::youtube::YoutubeMusicProvider;
use vk_ymusic_cdk::provider::ProviderId;
use vk_ymusic_cdk::storage::SqliteStore;
use vk_ymusic_cdk::transport::curl::{extract_vk_access_token, parse_curl_headers};

pub struct AppState {
    pub engine: SyncEngine,
}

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
        .map_err(|e| format!("не задан каталог данных приложения: {e}"))?;
    Ok(dir.join("browser.json"))
}

fn vk_file(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("не задан каталог данных приложения: {e}"))?;
    Ok(dir.join("vk_session.json"))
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
                "message": "Не выполнен вход. Вставьте cURL с music.youtube.com (см. инструкцию на карточке)."
            })
        }
    };
    let headers: std::collections::HashMap<String, String> =
        serde_json::from_str(&raw).unwrap_or_default();
    let yt = YoutubeMusicProvider::new(dummy_account(ProviderId::YoutubeMusic), headers);
    match yt.account_name().await {
        Ok(Some(name)) => json!({"loggedIn": true, "name": name.clone(), "message": format!("Вы вошли как {name}")}),
        Ok(None) => json!({"loggedIn": false, "name": null, "message": "Сохранённые данные не авторизуют. Вставьте свежий cURL."}),
        Err(e) => json!({"loggedIn": false, "name": null, "message": format!("Проверка не пройдена: {e}")}),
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
                "message": "Не выполнен вход. Вставьте cURL запроса eventHub.getToken с vk.com (см. инструкцию на карточке)."
            })
        }
    };
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    let token = value
        .get("access_token")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let vk = VkProvider::new(dummy_account(ProviderId::Vk), token);
    match vk.profile_name().await {
        Ok(Some(name)) if !name.is_empty() => {
            json!({"loggedIn": true, "name": name.clone(), "message": format!("Вы вошли как {name}")})
        }
        Ok(_) => json!({"loggedIn": false, "name": null, "message": "Сохранённый токен не работает. Вставьте свежий cURL."}),
        Err(e) => json!({"loggedIn": false, "name": null, "message": format!("Проверка не пройдена: {e}")}),
    }
}

/// Статус обеих сессий (проверяет сохранённые cURL/токены по сети).
#[tauri::command]
async fn session_status(app: AppHandle) -> Result<serde_json::Value, String> {
    let yt = youtube_status(&app).await;
    let vk = vk_status(&app).await;
    Ok(json!({"youtube": yt, "vk": vk}))
}

/// Вход в YouTube Music по cURL: парсит заголовки, сохраняет browser.json,
/// проверяет сессию через InnerTube account_menu.
#[tauri::command]
async fn import_youtube_curl(app: AppHandle, curl: String) -> Result<serde_json::Value, String> {
    let headers = parse_curl_headers(&curl);
    let has_auth = headers.get("authorization").is_some_and(|v| v.contains("SAPISIDHASH"));
    let has_cookie = headers.get("cookie").is_some_and(|v| v.contains("SAPISID"));
    if !has_auth || !has_cookie {
        return Err(
            "В cURL нет authorization/cookie с SAPISID. Скопируйте запрос с music.youtube.com, \
             будучи авторизованным (Copy as cURL), и вставьте целиком."
                .into(),
        );
    }

    let path = youtube_file(&app)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&headers).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| e.to_string())?;

    let yt = YoutubeMusicProvider::new(dummy_account(ProviderId::YoutubeMusic), headers);
    match yt.account_name().await {
        Ok(Some(name)) => Ok(json!({
            "loggedIn": true, "name": name.clone(),
            "message": format!("Вы вошли в YouTube Music как {name}")
        })),
        Ok(None) => Err(
            "Сервер не подтвердил авторизацию. Куки протухли или вставлены не полностью — \
             скопируйте свежий cURL с music.youtube.com."
                .into(),
        ),
        Err(e) => Err(format!("Проверка YouTube Music не пройдена: {e}")),
    }
}

/// Вход в VK по cURL: извлекает access_token, сохраняет сессию, проверяет users.get.
#[tauri::command]
async fn import_vk_curl(app: AppHandle, curl: String) -> Result<serde_json::Value, String> {
    let token = extract_vk_access_token(&curl);
    let headers = parse_curl_headers(&curl);
    let cookie = headers.get("cookie").cloned().unwrap_or_default();
    if token.is_none() && !cookie.contains("remixsid") {
        return Err(
            "В cURL нет access_token и remixsid. На vk.com откройте DevTools (F12) → Network \
             → XHR → F5 и скопируйте запрос web.api.vk.ru/method/eventHub.getToken (Copy as cURL)."
                .into(),
        );
    }

    let path = vk_file(&app)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let payload = json!({"access_token": token, "cookie": cookie});
    std::fs::write(&path, serde_json::to_string_pretty(&payload).unwrap())
        .map_err(|e| e.to_string())?;

    let vk = VkProvider::new(dummy_account(ProviderId::Vk), token);
    match vk.profile_name().await {
        Ok(Some(name)) if !name.is_empty() => Ok(json!({
            "loggedIn": true, "name": name.clone(),
            "message": format!("Вы вошли во ВКонтакте как {name}")
        })),
        Ok(_) => Err(
            "Токен не принят VK. Скопируйте свежий cURL запроса eventHub.getToken."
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
        return Ok(json!({"opened": true, "message": "Окно входа уже открыто"}));
    }

    WebviewWindowBuilder::new(&app, label, WebviewUrl::External(url.parse().map_err(|e: url::ParseError| e.to_string())?))
        .title(title)
        .inner_size(1100.0, 820.0)
        .build()
        .map_err(|e| format!("Не удалось открыть окно входа: {e}"))?;

    Ok(json!({
        "opened": true,
        "message": "Откроется окно входа. Войдите в аккаунт, затем скопируйте cURL этого запроса (F12 → Network → XHR → ПКМ → Copy as cURL) и вставьте на карточку."
    }))
}

/// Синхронизация: входная точка. Чтение/применение — через CDK-адаптеры.
#[tauri::command]
async fn start_sync(state: State<'_, AppState>, direction: String) -> Result<serde_json::Value, String> {
    let _ = &state.engine;
    Ok(json!({
        "started": false,
        "direction": direction,
        "message": "Вход выполнен. Полное чтение медиатеки и применение заменяются на CDK-адаптеры (fetch_snapshot/apply_ops) — они подключаются следующим шагом; авторизация уже сохраняется и проверяется."
    }))
}

/// Заглушка: реальная инициализация — через CDK после подключения
/// провайдеров и хранилища в каталоге данных приложения.
fn build_engine(app: &tauri::App) -> SyncEngine {
    let data_dir = app.path().app_data_dir().expect("app data dir");
    std::fs::create_dir_all(&data_dir).ok();
    let store = SqliteStore::open(&data_dir.join("vk-ymusic.db"))
        .expect("open sqlite store");

    // TODO: зарегистрировать VkProvider / YoutubeMusicProvider через
    // сохранённые cURL-сессии (browser.json / vk_session.json).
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
            import_youtube_curl,
            import_vk_curl,
            open_login_window,
            start_sync
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
