# vk-ymusic (Rust)

Serverless-приложение синхронизации медиатеки **VK Music ↔ YouTube Music**. Локальный Client Development Kit, без бэкенда.

## Структура

- `crates/vk-ymusic-cdk` - ядро на Rust (tokio, reqwest/rustls, rusqlite, keyring).
- `apps/desktop-mobile` - Tauri 2 (Desktop + Android).
- `docs/ARCHITECTURE.md` - инженерный документ.
- `docs/subagent-gpt-6.3-astra-report.md` - архитектурный отчёт `gpt-6.3-astra` (high thinking, Zo MCP).

## Сборка

```bash
cargo build -p vk-ymusic-cdk
cargo test -p vk-ymusic-cdk

# Desktop (dev)
cd apps/desktop-mobile && npm ci && npm run tauri dev

# Пакеты
npm run tauri build -- --bundles appimage,deb,rpm   # Linux
npm run tauri build -- --target universal-apple-darwin --bundles app,dmg  # macOS
npm run tauri build -- --bundles nsis               # Windows
npx tauri android build --apk                       # Android
```

Полный CI для 6 форматов: `.github/workflows/build-all.yml`.

> ⚠️ Адаптеры провайдеров (`vk.rs`, `youtube.rs`) - каркас с `unimplemented!` в точках сетевого доступа; реализация закрывается под документированные интерфейсы сервисов.
