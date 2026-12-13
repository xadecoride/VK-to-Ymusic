//! Команды Tauri: тонкая обёртка над CDK. Вся логика — в CDK.

use tauri::{Manager, State};
use vk_ymusic_cdk::config::EngineConfig;
use vk_ymusic_cdk::engine::SyncEngine;
use vk_ymusic_cdk::matching::FuzzyMatcher;
use vk_ymusic_cdk::storage::SqliteStore;

pub struct AppState {
    pub engine: SyncEngine,
}

/// Пример команды: статус сессий аккаунтов.
#[tauri::command]
async fn session_status(
    state: State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    // TODO: пройтись по аккаунтам и позвать validate_session.
    let _ = &state.engine;
    Ok(serde_json::json!({ "ok": true }))
}

/// Пример команды: запуск синхронизации с прогрессом (watch-канал).
#[tauri::command]
async fn start_sync(
    state: State<'_, AppState>,
    direction: String,
) -> Result<(), String> {
    let _ = direction;
    let _ = &state.engine;
    // TODO: spawn job с CancellationToken + progress watch.
    Ok(())
}

/// Заглушка: реальная инициализация — через CDK после подключения
/// провайдеров и хранилища в каталоге данных приложения.
fn build_engine(app: &tauri::App) -> SyncEngine {
    let data_dir = app.path().app_data_dir().expect("app data dir");
    std::fs::create_dir_all(&data_dir).ok();
    let store = SqliteStore::open(&data_dir.join("vk-ymusic.db"))
        .expect("open sqlite store");

    // TODO: зарегистрировать VkProvider / YandexMusicProvider через
    // AuthorizationBroker (WebView/ручной импорт cookie).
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
        .invoke_handler(tauri::generate_handler![session_status, start_sync])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
