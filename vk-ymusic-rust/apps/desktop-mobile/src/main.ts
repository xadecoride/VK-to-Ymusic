import { invoke } from "@tauri-apps/api/core";
import "./style.css";

interface SessionInfo {
  loggedIn: boolean;
  name: string | null;
  message: string;
}

const ytStatus = document.querySelector<HTMLElement>("#yt-status");
const vkStatus = document.querySelector<HTMLElement>("#vk-status");
const syncButton = document.querySelector<HTMLButtonElement>("#sync-start");
const syncStatus = document.querySelector<HTMLElement>("#sync-status");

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
  if (syncStatus) syncStatus.textContent = "Запускаю синхронизацию...";
  try {
    const res = await invoke<{ message: string }>("start_sync", { direction });
    if (syncStatus) syncStatus.textContent = res.message;
  } catch (e) {
    if (syncStatus) syncStatus.textContent = `Ошибка синхронизации: ${String(e)}`;
  } finally {
    refreshSync();
  }
});

void refreshSessions();
