import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./style.css";

interface SyncProgressEvent {
  phase: string;
  completed: number;
  total: number;
  current: string;
  liked: number;
  already_liked: number;
  not_found: number;
  ambiguous: number;
  errors: number;
}

interface MigrationReport {
  total: number;
  liked: number;
  already_liked: number;
  not_found: number;
  ambiguous: number;
  errors: number;
  not_found_tracks: string[];
  ambiguous_tracks: string[];
  snapshot_id: string | null;
}

interface SessionInfo {
  loggedIn: boolean;
  name: string | null;
  message: string;
}

const ytStatus = document.querySelector<HTMLElement>("#yt-status");
const vkStatus = document.querySelector<HTMLElement>("#vk-status");
const syncButton = document.querySelector<HTMLButtonElement>("#sync-start");
const syncStatus = document.querySelector<HTMLElement>("#sync-status");
const syncBar = document.querySelector<HTMLElement>("#sync-bar");
const syncLog = document.querySelector<HTMLElement>("#sync-log");

void listen<SyncProgressEvent>("sync-progress", (event) => {
  // Прогресс приходит событиями; ошибки подписки не должны ломать UI.
  const p = event.payload;
  const pct = p.total > 0 ? Math.round((p.completed / p.total) * 100) : 0;
  if (syncBar) syncBar.style.width = `${pct}%`;
  if (syncStatus) {
    syncStatus.textContent =
      `${p.phase} ${p.completed}/${p.total}` +
      (p.current ? ` - ${p.current}` : "") +
      ` | лайкнуто ${p.liked}, уже было ${p.already_liked}, не найдено ${p.not_found}, спорных ${p.ambiguous}, ошибок ${p.errors}`;
  }
}).catch((e) => {
  if (syncStatus) syncStatus.textContent = `Не удалось подписаться на события прогресса: ${String(e)}`;
});

let ytLoggedIn = false;
let vkLoggedIn = false;

function refreshSync() {
  if (syncButton) syncButton.disabled = !(ytLoggedIn && vkLoggedIn);
  if (syncStatus && ytLoggedIn && vkLoggedIn) {
    syncStatus.textContent = "Оба аккаунта авторизованы - можно запускать синхронизацию.";
  }
}

function show(el: HTMLElement | null, info: SessionInfo, prefix: string) {
  if (!el) return;
  el.textContent = `${prefix}: ${info.message}`;
  el.classList.toggle("ok", info.loggedIn);
  el.classList.toggle("err", !info.loggedIn);
}

async function refreshSessions() {
  try {
    const res = await invoke<{ youtube: SessionInfo; vk: SessionInfo }>("session_status");
    ytLoggedIn = res.youtube.loggedIn;
    vkLoggedIn = res.vk.loggedIn;
    show(ytStatus, res.youtube, "YouTube Music");
    show(vkStatus, res.vk, "ВКонтакте");
  } catch (e) {
    if (ytStatus) ytStatus.textContent = `YouTube Music: ошибка проверки сессии: ${String(e)}`;
    if (vkStatus) vkStatus.textContent = `ВКонтакте: ошибка проверки сессии: ${String(e)}`;
  }
  refreshSync();
}

async function openWindow(provider: "youtube" | "vk", statusEl: HTMLElement | null, prefix: string) {
  try {
    const res = await invoke<{ message: string }>("open_login_window", { provider });
    if (statusEl) statusEl.textContent = `${prefix}: ${res.message}`;
  } catch (e) {
    if (statusEl) statusEl.textContent = `${prefix}: не удалось открыть окно входа: ${String(e)}`;
  }
}

async function grabCookies(
  command: string,
  statusEl: HTMLElement | null,
  prefix: string,
  setLoggedIn: (v: boolean) => void,
) {
  if (statusEl) statusEl.textContent = `${prefix}: забираю cookie из окна входа и проверяю сессию...`;
  try {
    const info = await invoke<SessionInfo>(command);
    setLoggedIn(info.loggedIn);
    show(statusEl, info, prefix);
  } catch (e) {
    setLoggedIn(false);
    if (statusEl) {
      statusEl.textContent = `${prefix}: ${String(e)}`;
      statusEl.classList.add("err");
    }
  } finally {
    refreshSync();
  }
}

document.querySelector("#yt-open")?.addEventListener("click", () => openWindow("youtube", ytStatus, "YouTube Music"));
document.querySelector("#vk-open")?.addEventListener("click", () => openWindow("vk", vkStatus, "ВКонтакте"));
document.querySelector("#yt-grab")?.addEventListener("click", () =>
  grabCookies("grab_youtube_cookies", ytStatus, "YouTube Music", (v) => (ytLoggedIn = v)),
);
document.querySelector("#vk-grab")?.addEventListener("click", () =>
  grabCookies("grab_vk_cookies", vkStatus, "ВКонтакте", (v) => (vkLoggedIn = v)),
);

syncButton?.addEventListener("click", async () => {
  const direction =
    document.querySelector<HTMLInputElement>('input[name="direction"]:checked')?.value ?? "vk-to-youtube";
  if (syncButton) syncButton.disabled = true;
  if (syncBar) syncBar.style.width = "0%";
  if (syncStatus) syncStatus.textContent = "Запускаю синхронизацию...";
  if (syncLog) syncLog.textContent = "";
  try {
    const res = await invoke<{ started: boolean; message: string; report?: MigrationReport }>(
      "start_sync",
      { direction },
    );
    if (syncStatus) syncStatus.textContent = res.message;
    if (res.report && syncLog) {
      const lines: string[] = [];
      if (res.report.not_found_tracks.length > 0) {
        lines.push("Не найдено:");
        lines.push(...res.report.not_found_tracks.slice(0, 10).map((t) => `- ${t}`));
      }
      if (res.report.ambiguous_tracks.length > 0) {
        lines.push("Спорные (нужен ручной выбор):");
        lines.push(...res.report.ambiguous_tracks.slice(0, 10).map((t) => `- ${t}`));
      }
      syncLog.textContent = lines.join("\n");
    }
    if (syncBar) syncBar.style.width = "100%";
  } catch (e) {
    if (syncStatus) syncStatus.textContent = `Ошибка синхронизации: ${String(e)}`;
  } finally {
    refreshSync();
  }
});

void refreshSessions();
