import { invoke } from "@tauri-apps/api/core";
import "./style.css";

interface SessionInfo {
  loggedIn: boolean;
  name: string | null;
  message: string;
}

const ytStatus = document.querySelector<HTMLElement>("#yt-status");
const vkStatus = document.querySelector<HTMLElement>("#vk-status");
const ytCurl = document.querySelector<HTMLTextAreaElement>("#yt-curl");
const vkCurl = document.querySelector<HTMLTextAreaElement>("#vk-curl");
const syncButton = document.querySelector<HTMLButtonElement>("#sync-start");
const syncStatus = document.querySelector<HTMLElement>("#sync-status");

let ytLoggedIn = false;
let vkLoggedIn = false;

function refreshSync() {
  if (syncButton) syncButton.disabled = !(ytLoggedIn && vkLoggedIn);
  if (syncStatus && ytLoggedIn && vkLoggedIn) {
    syncStatus.textContent = "Оба аккаунта авторизованы — можно запускать синхронизацию.";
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

async function doLogin(
  buttonId: string,
  textarea: HTMLTextAreaElement | null,
  statusEl: HTMLElement | null,
  command: string,
  prefix: string,
  setLoggedIn: (v: boolean) => void,
) {
  const button = document.querySelector<HTMLButtonElement>(buttonId);
  const curl = textarea?.value.trim() ?? "";
  if (!curl) {
    if (statusEl) statusEl.textContent = `${prefix}: сначала вставьте cURL (инструкция на карточке).`;
    return;
  }
  if (button) button.disabled = true;
  if (statusEl) statusEl.textContent = `${prefix}: проверяю и сохраняю сессию…`;
  try {
    const info = await invoke<SessionInfo>(command, { curl });
    setLoggedIn(info.loggedIn);
    show(statusEl, info, prefix);
  } catch (e) {
    setLoggedIn(false);
    if (statusEl) {
      statusEl.textContent = `${prefix}: ${String(e)}`;
      statusEl.classList.add("err");
    }
  } finally {
    if (button) button.disabled = false;
    refreshSync();
  }
}

document.querySelector("#yt-login")?.addEventListener("click", () =>
  doLogin("#yt-login", ytCurl, ytStatus, "import_youtube_curl", "YouTube Music", (v) => (ytLoggedIn = v)),
);
document.querySelector("#vk-login")?.addEventListener("click", () =>
  doLogin("#vk-login", vkCurl, vkStatus, "import_vk_curl", "ВКонтакте", (v) => (vkLoggedIn = v)),
);

async function openWindow(provider: "youtube" | "vk", statusEl: HTMLElement | null, prefix: string) {
  try {
    const res = await invoke<{ message: string }>("open_login_window", { provider });
    if (statusEl) statusEl.textContent = `${prefix}: ${res.message}`;
  } catch (e) {
    if (statusEl) statusEl.textContent = `${prefix}: не удалось открыть окно входа: ${String(e)}`;
  }
}

document.querySelector("#yt-open")?.addEventListener("click", () => openWindow("youtube", ytStatus, "YouTube Music"));
document.querySelector("#vk-open")?.addEventListener("click", () => openWindow("vk", vkStatus, "ВКонтакте"));

syncButton?.addEventListener("click", async () => {
  const direction =
    document.querySelector<HTMLInputElement>('input[name="direction"]:checked')?.value ?? "vk-to-youtube";
  if (syncButton) syncButton.disabled = true;
  if (syncStatus) syncStatus.textContent = "Запускаю синхронизацию…";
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
