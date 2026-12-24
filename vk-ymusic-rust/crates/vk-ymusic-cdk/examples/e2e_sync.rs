//! Живой e2e-инструмент для проверки синхронизации VK -> YouTube Music.
//!
//! Читает сохранённые cookie-сессии приложения из каталога данных
//! и гоняет настоящий поиск/матчинг/лайки. Секреты никуда не пишет.
//!
//! Примеры:
//!   cargo run -p vk-ymusic-cdk --example e2e_sync -- --probe "The Weeknd"
//!   cargo run -p vk-ymusic-cdk --example e2e_sync -- --limit 5 --db /tmp/opencode/e2e.db
//!   cargo run -p vk-ymusic-cdk --example e2e_sync -- --full --db ~/.local/share/dev.lecoo.vkymusic/vk-ymusic.db

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use tokio_util::sync::CancellationToken;
use vk_ymusic_cdk::config::EngineConfig;
use vk_ymusic_cdk::domain::account::AccountKey;
use vk_ymusic_cdk::domain::track::{Track, TrackQuery};
use vk_ymusic_cdk::engine::{SyncEngine, SyncProgress};
use vk_ymusic_cdk::matching::normalize::{detect_variants, normalize_string};
use vk_ymusic_cdk::matching::FuzzyMatcher;
use vk_ymusic_cdk::provider::vk::VkProvider;
use vk_ymusic_cdk::provider::youtube::YoutubeMusicProvider;
use vk_ymusic_cdk::provider::{MusicProvider, ProviderId};
use vk_ymusic_cdk::storage::SqliteStore;

fn read_json(path: &str) -> serde_json::Value {
    let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&raw).expect("valid json")
}

fn data_dir() -> String {
    if let Ok(dir) = std::env::var("VK_YMUSIC_DATA_DIR") {
        return dir;
    }
    let home = std::env::var("HOME").expect("HOME");
    format!("{home}/.local/share/dev.lecoo.vkymusic")
}

fn dummy(provider: ProviderId) -> AccountKey {
    AccountKey {
        provider,
        local_id: uuid::Uuid::new_v4(),
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn build_providers() -> (Arc<VkProvider>, Arc<YoutubeMusicProvider>) {
    let base = data_dir();
    let yt_value = read_json(&format!("{base}/youtube_session.json"));
    let yt_cookie = yt_value["cookie"].as_str().unwrap_or_default().to_owned();
    let yt_ua = yt_value["user_agent"]
        .as_str()
        .unwrap_or("Mozilla/5.0")
        .to_owned();
    let mut yt_headers: HashMap<String, String> = HashMap::new();
    yt_headers.insert("cookie".into(), yt_cookie);
    yt_headers.insert("user-agent".into(), yt_ua);

    let vk_value = read_json(&format!("{base}/vk_session.json"));
    let vk_cookie = vk_value["cookie"].as_str().unwrap_or_default().to_owned();

    (
        Arc::new(VkProvider::new(dummy(ProviderId::Vk), vk_cookie)),
        Arc::new(YoutubeMusicProvider::new(
            dummy(ProviderId::YoutubeMusic),
            yt_headers,
        )),
    )
}

fn track_label(track: &Track) -> String {
    let artists = track
        .artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if artists.is_empty() {
        track.title.clone()
    } else {
        format!("{artists} - {}", track.title)
    }
}

async fn run_probe(needle: &str, max_tracks: usize) -> Result<(), String> {
    let (vk, yt) = build_providers();
    let cancel = CancellationToken::new();
    let snap = vk
        .fetch_snapshot(cancel.clone())
        .await
        .map_err(|e| e.to_string())?;
    let needle_lower = needle.to_lowercase();
    let tracks: Vec<Track> = snap
        .tracks
        .into_iter()
        .filter(|t| track_label(t).to_lowercase().contains(&needle_lower))
        .take(max_tracks)
        .collect();
    println!("probe: найдено треков VK по '{needle}': {}", tracks.len());
    let matcher = FuzzyMatcher::default();
    for track in tracks {
        println!("\n=== {} ===", track_label(&track));
        println!("    варианты VK: {:?}", detect_variants(&track.title));
        let query = TrackQuery {
            title: track.title.clone(),
            artists: track
                .artists
                .iter()
                .map(|a| a.name.clone())
                .collect(),
            duration_ms: track.duration_ms,
            album: track.album.as_ref().map(|a| a.title.clone()),
        };
        let base = track_label(&track);
        let base_title = normalize_string(&track.title);
        let artist_text = track.artists.first().map(|a| a.name.clone()).unwrap_or_default();
        let variant = |suffix: &str| {
            if artist_text.is_empty() {
                format!("{base_title} {suffix}")
            } else {
                format!("{artist_text} {base_title} {suffix}")
            }
        };
        let queries = vec![
            (base.clone(), true),
            (base, false),
            (variant("slowed reverb"), false),
            (variant("sped up"), false),
            (variant("nightcore"), false),
        ];
        for (text, songs_only) in queries {
            let res = yt.search_text(&text, songs_only, cancel.clone()).await;
            match res {
                Ok(candidates) => {
                    let mut best_confident: Option<(String, f32, String)> = None;
                    let mut best_any: Option<(String, f32, String)> = None;
                    for c in &candidates {
                        let m = matcher.match_track(&query, &c.track);
                        let info = format!(
                            "{} / {} [score {:.2} title {:.2} artist {:.2} dur_ok {} stage {:?} cvar {:?}]",
                            c.track
                                .artists
                                .iter()
                                .map(|a| a.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                            c.track.title,
                            m.score,
                            m.title_score,
                            m.artist_score,
                            m.duration_ok,
                            m.stage,
                            m.candidate_variant
                        );
                        if m.is_confident() {
                            if best_confident.as_ref().map(|(_, s, _)| m.score > *s).unwrap_or(true) {
                                best_confident = Some((c.track.key.remote_id.clone(), m.score, info.clone()));
                            }
                        }
                        if best_any.as_ref().map(|(_, s, _)| m.score > *s).unwrap_or(true) {
                            best_any = Some((c.track.key.remote_id.clone(), m.score, info));
                        }
                    }
                    println!("  query [{songs_only}] {text}");
                    println!("    candidates: {}", candidates.len());
                    if let Some((id, _, info)) = best_confident {
                        println!("    CONFIDENT {id}: {info}");
                    } else if let Some((id, _, info)) = best_any {
                        println!("    best {id}: {info}");
                    }
                }
                Err(e) => println!("  query ERROR {text}: {e}"),
            }
        }
    }
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(needle) = arg_value(&args, "--probe") {
        let max_tracks = arg_value(&args, "--max")
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);
        if let Err(e) = run_probe(&needle, max_tracks).await {
            eprintln!("PROBE ERROR: {e}");
            std::process::exit(1);
        }
        return;
    }

    let limit: Option<usize> = if flag(&args, "--full") {
        None
    } else {
        Some(
            arg_value(&args, "--limit")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5),
        )
    };
    let db_path = arg_value(&args, "--db")
        .unwrap_or_else(|| "/tmp/opencode/e2e_sync.db".to_owned());
    if let Some(parent) = std::path::Path::new(&db_path).parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if limit.is_some() && db_path.starts_with("/tmp/") {
        let _ = std::fs::remove_file(&db_path);
        let _ = std::fs::remove_file(format!("{db_path}-wal"));
        let _ = std::fs::remove_file(format!("{db_path}-shm"));
    }

    let (vk, yt) = build_providers();
    let providers: Vec<Arc<dyn MusicProvider>> = vec![vk, yt];
    let store = match SqliteStore::open(std::path::Path::new(&db_path)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Не удалось открыть БД {db_path}: {e}");
            std::process::exit(1);
        }
    };
    let engine = SyncEngine::new(
        providers,
        Arc::new(store),
        FuzzyMatcher::default(),
        EngineConfig::default(),
    );

    let (tx, mut rx) = tokio::sync::mpsc::channel::<SyncProgress>(256);
    let printer = tokio::spawn(async move {
        let mut last_completed: u64 = u64::MAX;
        let mut last_result_index: u64 = 0;
        while let Some(p) = rx.recv().await {
            if let Some(track) = &p.last_result {
                if track.index != last_result_index {
                    last_result_index = track.index;
                    let match_info = track
                        .matched_title
                        .as_ref()
                        .map(|t| {
                            format!(
                                " -> {} / {}",
                                track.matched_artists.join(", "),
                                t
                            )
                        })
                        .unwrap_or_default();
                    let note = track.note.as_deref().unwrap_or("");
                    println!(
                        "[{:>4}/{}] {:?}{} | {} - {}{} | {}",
                        p.completed,
                        p.total,
                        track.outcome,
                        if track.is_variant { " (вариант)" } else { "" },
                        track.source_artists.join(", "),
                        track.source_title,
                        match_info,
                        note
                    );
                }
                continue;
            }
            if p.completed != last_completed || p.phase == "Готово" {
                println!(
                    "PROGRESS phase='{}' {}/{} liked={} already={} variant={} not_found={} ambiguous={} errors={} ({} ms) {}",
                    p.phase,
                    p.completed,
                    p.total,
                    p.liked,
                    p.already_liked,
                    p.variant_matched,
                    p.not_found,
                    p.ambiguous,
                    p.errors,
                    p.elapsed_ms,
                    p.current
                );
                last_completed = p.completed;
            }
        }
    });

    let started = Instant::now();
    let result = engine
        .migrate_vk_to_youtube_limited(tx, CancellationToken::new(), limit)
        .await;
    let _ = printer.await;
    match result {
        Ok(report) => {
            println!(
                "DONE in {} ms: total={} liked={} already={} variant={} not_found={} ambiguous={} errors={} snapshot={:?}",
                report.elapsed_ms,
                report.total,
                report.liked,
                report.already_liked,
                report.variant_matched,
                report.not_found,
                report.ambiguous,
                report.errors,
                report.snapshot_id
            );
            println!("Проверка wall time: {} ms", started.elapsed().as_millis());
        }
        Err(e) => {
            eprintln!("SYNC ERROR: {e}");
            std::process::exit(1);
        }
    }
}
