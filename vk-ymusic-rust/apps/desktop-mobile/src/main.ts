import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./style.css";

type TrackOutcome = "liked" | "already_liked" | "not_found" | "ambiguous" | "error";

interface TrackResult {
  index: number;
  vk_id: string;
  source_title: string;
  source_artists: string[];
  source_duration_ms: number | null;
  outcome: TrackOutcome;
  matched_title: string | null;
  matched_artists: string[];
  matched_video_id: string | null;
  matched_url: string | null;
  matched_duration_ms: number | null;
  score: number | null;
  match_kind: string | null;
  is_variant: boolean;
  matched_variant: string | null;
  matched_album: string | null;
  queries_tried: string[];
  note: string | null;
}

interface SyncProgressEvent {
  phase: string;
  completed: number;
  total: number;
  current: string;
  liked: number;
  already_liked: number;
  variant_matched: number;
  not_found: number;
  ambiguous: number;
  errors: number;
  elapsed_ms: number;
  last_result?: TrackResult | null;
}

interface MigrationReport {
  total: number;
  liked: number;
  already_liked: number;
  variant_matched: number;
  not_found: number;
  ambiguous: number;
  errors: number;
  results: TrackResult[];
  snapshot_id: string | null;
  elapsed_ms: number;
}

interface SessionInfo {
  loggedIn: boolean;
  name: string | null;
  message: string;
}

type FilterKey =
  | "all"
  | "liked"
  | "already"
  | "variant"
  | "not_found"
  | "ambiguous"
  | "error";

const $ = <T extends HTMLElement>(selector: string): T | null =>
  document.querySelector<T>(selector);

const ytStatus = $("#yt-status");
const ytNote = $("#yt-note");
const vkStatus = $("#vk-status");
const vkNote = $("#vk-note");
const ytGrab = $<HTMLButtonElement>("#yt-grab");
const vkGrab = $<HTMLButtonElement>("#vk-grab");
const syncButton = $<HTMLButtonElement>("#sync-start");
const syncStatus = $("#sync-status");
const syncBar = $("#sync-bar");
const progressTrack = $("#progress-track");
const progressPercent = $("#progress-percent");
const progressCount = $("#progress-count");
const feed = $("#feed");
const feedEmpty = $("#feed-empty");
const filters = $("#filters");

const stats: Record<string, HTMLElement | null> = {
  liked: $("#stat-liked"),
  already: $("#stat-already"),
  variant: $("#stat-variant"),
  not_found: $("#stat-notfound"),
  ambiguous: $("#stat-ambiguous"),
  errors: $("#stat-errors"),
};

let ytLoggedIn = false;
let vkLoggedIn = false;
let running = false;
let hasRun = false;
let lastStatusWasAuthPrompt = true;

const results = new Map<number, TrackResult>();
const nodes = new Map<number, HTMLElement>();
let activeFilter: FilterKey = "all";

function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function formatDuration(ms: number | null | undefined): string {
  if (!ms || ms <= 0) return "нет данных";
  const totalSec = Math.round(ms / 1000);
  const minutes = Math.floor(totalSec / 60);
  const seconds = totalSec % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function formatTrack(artists: string[], title: string): string {
  const names = artists.filter((a) => a.trim().length > 0).join(", ");
  return names ? `${names} - ${title}` : title;
}

function outcomeLabel(result: TrackResult): string {
  switch (result.outcome) {
    case "liked":
      return result.is_variant ? "Лайк, вариант" : "Лайк поставлен";
    case "already_liked":
      return result.is_variant ? "Уже был, вариант" : "Уже был лайк";
    case "not_found":
      return "Не найдено";
    case "ambiguous":
      return "Спорный";
    case "error":
      return "Ошибка";
  }
}

function outcomeClass(result: TrackResult): string {
  switch (result.outcome) {
    case "liked":
      return result.is_variant ? "badge-variant" : "badge-liked";
    case "already_liked":
      return result.is_variant ? "badge-variant" : "badge-already";
    case "not_found":
      return "badge-not-found";
    case "ambiguous":
      return "badge-ambiguous";
    case "error":
      return "badge-error";
  }
}

function matchesFilter(result: TrackResult, filter: FilterKey): boolean {
  if (filter === "all") return true;
  if (filter === "variant") {
    return (
      result.is_variant &&
      (result.outcome === "liked" || result.outcome === "already_liked")
    );
  }
  if (filter === "liked") return result.outcome === "liked";
  if (filter === "already") return result.outcome === "already_liked";
  return result.outcome === filter;
}

function addDetail(
  grid: HTMLElement,
  label: string,
  value: string,
  wide = false,
): void {
  const cell = h("div", wide ? "detail-wide" : undefined);
  cell.appendChild(h("dt", undefined, label));
  cell.appendChild(h("dd", undefined, value));
  grid.appendChild(cell);
}

function buildEntry(result: TrackResult): HTMLElement {
  const entry = h("details", "entry") as HTMLDetailsElement;
  entry.dataset.index = String(result.index);

  const summary = h("summary");

  const badge = h("span", `badge ${outcomeClass(result)}`, outcomeLabel(result));
  entry.dataset.badge = outcomeLabel(result);
  summary.appendChild(badge);

  summary.appendChild(h("span", "entry-index", `#${result.index}`));

  const source = h("span", "entry-source");
  source.appendChild(h("span", "entry-primary", result.source_title));
  source.appendChild(
    h(
      "span",
      "entry-secondary",
      result.source_artists.length > 0
        ? result.source_artists.join(", ")
        : "Исполнитель не указан",
    ),
  );
  summary.appendChild(source);

  const match = h("span", "entry-match");
  if (result.matched_title) {
    match.appendChild(h("span", "entry-primary", result.matched_title));
    const secondaryParts: string[] = [];
    if (result.matched_artists.length > 0) {
      secondaryParts.push(result.matched_artists.join(", "));
    }
    if (result.matched_variant) {
      secondaryParts.push(result.matched_variant);
    }
    if (secondaryParts.length > 0) {
      match.appendChild(h("span", "entry-secondary", secondaryParts.join(" / ")));
    }
  } else {
    const fallback =
      result.outcome === "not_found"
        ? "Совпадений нет"
        : result.outcome === "error"
          ? "Поиск не удался"
          : "Совпадение не выбрано";
    match.appendChild(h("span", "entry-secondary", fallback));
  }
  summary.appendChild(match);

  summary.appendChild(
    h(
      "span",
      "entry-score",
      typeof result.score === "number" ? `${Math.round(result.score * 100)}%` : "",
    ),
  );

  entry.appendChild(summary);

  const details = h("div", "entry-details");
  const grid = h("dl", "detail-grid");

  addDetail(grid, "Источник", formatTrack(result.source_artists, result.source_title));
  addDetail(
    grid,
    "На YouTube Music",
    result.matched_title
      ? formatTrack(result.matched_artists, result.matched_title)
      : "не выбран",
  );
  if (result.match_kind) {
    const scoreText =
      typeof result.score === "number"
        ? `, совпадение ${Math.round(result.score * 100)}%`
        : "";
    addDetail(grid, "Как совпало", `${result.match_kind}${scoreText}`);
  }
  if (result.matched_variant) {
    addDetail(grid, "Формат на YouTube", result.matched_variant);
  }
  if (result.matched_title) {
    addDetail(
      grid,
      "Длительности",
      `${formatDuration(result.source_duration_ms)} / ${formatDuration(result.matched_duration_ms)}`,
    );
  }
  if (result.matched_album) {
    addDetail(grid, "Альбом", result.matched_album);
  }
  if (result.note) {
    addDetail(grid, "Заметка", result.note);
  }
  if (result.matched_url) {
    const cell = h("div");
    cell.appendChild(h("dt", undefined, "Ссылка"));
    const dd = h("dd");
    const link = h("span", "detail-link", result.matched_url);
    dd.appendChild(link);
    cell.appendChild(dd);
    grid.appendChild(cell);
  }

  if (result.queries_tried.length > 0) {
    const cell = h("div", "detail-wide");
    cell.appendChild(h("dt", undefined, "Поисковые запросы"));
    const dd = h("dd");
    const list = h("ul", "detail-queries");
    for (const query of result.queries_tried) {
      list.appendChild(h("li", undefined, query));
    }
    dd.appendChild(list);
    cell.appendChild(dd);
    grid.appendChild(cell);
  }

  details.appendChild(grid);
  entry.appendChild(details);

  if (!matchesFilter(result, activeFilter)) {
    entry.classList.add("is-hidden");
  }

  return entry;
}

function upsertResult(result: TrackResult): void {
  if (results.has(result.index) && nodes.has(result.index)) {
    results.set(result.index, result);
    return;
  }
  results.set(result.index, result);
  if (!feed) return;
  const entry = buildEntry(result);
  nodes.set(result.index, entry);
  // События идут в порядке медиатеки, но при возобновлении порядок может
  // сбиться: вставляем по номеру трека.
  const nextIndex = Array.from(results.keys())
    .filter((key) => key > result.index)
    .sort((a, b) => a - b)[0];
  const nextNode = nextIndex !== undefined ? nodes.get(nextIndex) : undefined;
  if (nextNode && nextNode.parentElement === feed) {
    feed.insertBefore(entry, nextNode);
  } else {
    feed.appendChild(entry);
  }
  feedEmpty?.classList.add("is-hidden");
}

function updateFilterCounts(): void {
  const counts: Record<FilterKey, number> = {
    all: results.size,
    liked: 0,
    already: 0,
    variant: 0,
    not_found: 0,
    ambiguous: 0,
    error: 0,
  };
  for (const result of results.values()) {
    if (result.outcome === "liked") counts.liked += 1;
    if (result.outcome === "already_liked") counts.already += 1;
    if (matchesFilter(result, "variant")) counts.variant += 1;
    if (result.outcome === "not_found") counts.not_found += 1;
    if (result.outcome === "ambiguous") counts.ambiguous += 1;
    if (result.outcome === "error") counts.error += 1;
  }
  for (const key of Object.keys(counts) as FilterKey[]) {
    const el = filters?.querySelector<HTMLElement>(`[data-count="${key}"]`);
    if (el) el.textContent = String(counts[key]);
  }
}

function applyFilter(filter: FilterKey): void {
  activeFilter = filter;
  filters?.querySelectorAll<HTMLButtonElement>(".filter").forEach((button) => {
    const isActive = button.dataset.filter === filter;
    button.classList.toggle("is-active", isActive);
    button.setAttribute("aria-pressed", String(isActive));
  });
  for (const [index, node] of nodes) {
    const result = results.get(index);
    const visible = result ? matchesFilter(result, filter) : false;
    node.classList.toggle("is-hidden", !visible);
  }
}

function updateStats(values: {
  liked: number;
  already_liked: number;
  variant_matched: number;
  not_found: number;
  ambiguous: number;
  errors: number;
}): void {
  if (stats.liked) stats.liked.textContent = String(values.liked);
  if (stats.already) stats.already.textContent = String(values.already_liked);
  if (stats.variant) stats.variant.textContent = String(values.variant_matched);
  if (stats.not_found) stats.not_found.textContent = String(values.not_found);
  if (stats.ambiguous) stats.ambiguous.textContent = String(values.ambiguous);
  if (stats.errors) stats.errors.textContent = String(values.errors);
}

function setProgress(completed: number, total: number): void {
  const pct = total > 0 ? Math.round((completed / total) * 100) : 0;
  if (syncBar) syncBar.style.width = `${pct}%`;
  if (progressPercent) progressPercent.textContent = `${pct}%`;
  if (progressCount) progressCount.textContent = `${completed} из ${total}`;
  progressTrack?.setAttribute("aria-valuenow", String(pct));
}

function setStatus(text: string): void {
  if (syncStatus) syncStatus.textContent = text;
}

void listen<SyncProgressEvent>("sync-progress", (event) => {
  const p = event.payload;
  setProgress(p.completed, p.total);
  updateStats({
    liked: p.liked,
    already_liked: p.already_liked,
    variant_matched: p.variant_matched,
    not_found: p.not_found,
    ambiguous: p.ambiguous,
    errors: p.errors,
  });
  if (p.last_result) {
    upsertResult(p.last_result);
    updateFilterCounts();
  }
  const current = p.current ? ` Сейчас: ${p.current}.` : "";
  setStatus(`${p.phase}. Обработано ${p.completed} из ${p.total}.${current}`);
}).catch((error) => {
  setStatus(`Не удалось подписаться на события прогресса: ${String(error)}`);
});

function refreshSyncButton(): void {
  if (!syncButton) return;
  syncButton.disabled = !(ytLoggedIn && vkLoggedIn) || running;
  syncButton.textContent = running ? "Перенос идёт" : "Запустить перенос";
}

function refreshAuthPrompt(): void {
  if (running || hasRun) return;
  if (lastStatusWasAuthPrompt) {
    if (ytLoggedIn && vkLoggedIn) {
      setStatus("Оба аккаунта готовы. Можно запускать перенос.");
    } else {
      setStatus("Войдите в оба аккаунта, чтобы запустить перенос.");
    }
  }
}

function showSession(
  provider: "yt" | "vk",
  info: SessionInfo,
): void {
  const statusEl = provider === "yt" ? ytStatus : vkStatus;
  const noteEl = provider === "yt" ? ytNote : vkNote;
  if (provider === "yt") ytLoggedIn = info.loggedIn;
  else vkLoggedIn = info.loggedIn;

  if (statusEl) {
    statusEl.textContent = info.loggedIn ? "Сессия активна" : "Нужен вход";
    statusEl.classList.toggle("ok", info.loggedIn);
    statusEl.classList.toggle("err", !info.loggedIn);
  }
  if (noteEl) noteEl.textContent = info.message;
  refreshSyncButton();
  refreshAuthPrompt();
}

async function refreshSessions(): Promise<void> {
  try {
    const res = await invoke<{ youtube: SessionInfo; vk: SessionInfo }>("session_status");
    showSession("yt", res.youtube);
    showSession("vk", res.vk);
  } catch (error) {
    if (ytNote) ytNote.textContent = `Не удалось проверить сессию: ${String(error)}`;
    if (vkNote) vkNote.textContent = `Не удалось проверить сессию: ${String(error)}`;
  }
}

async function openLogin(provider: "youtube" | "vk"): Promise<void> {
  const isYt = provider === "youtube";
  const statusEl = isYt ? ytStatus : vkStatus;
  const noteEl = isYt ? ytNote : vkNote;
  const grabButton = isYt ? ytGrab : vkGrab;
  if (noteEl) noteEl.textContent = "Открываю окно входа...";
  try {
    const res = await invoke<{ opened: boolean; message: string }>("open_login_window", {
      provider,
    });
    if (noteEl) noteEl.textContent = res.message;
    if (statusEl) {
      statusEl.textContent = "Окно входа открыто";
      statusEl.classList.remove("ok", "err");
    }
    if (grabButton) grabButton.disabled = false;
  } catch (error) {
    if (noteEl) noteEl.textContent = `Не удалось открыть окно входа: ${String(error)}`;
  }
}

async function grabCookies(provider: "yt" | "vk"): Promise<void> {
  const isYt = provider === "yt";
  const statusEl = isYt ? ytStatus : vkStatus;
  const noteEl = isYt ? ytNote : vkNote;
  const command = isYt ? "grab_youtube_cookies" : "grab_vk_cookies";
  const label = isYt ? "YouTube Music" : "ВКонтакте";
  if (statusEl) {
    statusEl.textContent = "Проверяю cookie";
    statusEl.classList.remove("ok", "err");
  }
  if (noteEl) noteEl.textContent = "Забираю cookie из окна входа и проверяю сессию...";
  try {
    const info = await invoke<SessionInfo>(command);
    showSession(provider, {
      ...info,
      message: info.loggedIn
        ? `${info.message} Сессию можно проверить повторно при следующем запуске.`
        : info.message,
    });
  } catch (error) {
    if (isYt) ytLoggedIn = false;
    else vkLoggedIn = false;
    if (statusEl) {
      statusEl.textContent = "Нужен вход";
      statusEl.classList.remove("ok");
      statusEl.classList.add("err");
    }
    if (noteEl) noteEl.textContent = `${label}: ${String(error)}`;
    refreshSyncButton();
    refreshAuthPrompt();
  }
}

function resetFeed(): void {
  results.clear();
  nodes.clear();
  if (feed) feed.replaceChildren();
  feedEmpty?.classList.remove("is-hidden");
  updateFilterCounts();
  filterTo("all");
}

function filterTo(filter: FilterKey): void {
  applyFilter(filter);
}

filters?.addEventListener("click", (event) => {
  const target = (event.target as HTMLElement).closest<HTMLButtonElement>(".filter");
  if (!target?.dataset.filter) return;
  applyFilter(target.dataset.filter as FilterKey);
});

document.querySelector("#yt-open")?.addEventListener("click", () => {
  void openLogin("youtube");
});
document.querySelector("#vk-open")?.addEventListener("click", () => {
  void openLogin("vk");
});
document.querySelector("#yt-grab")?.addEventListener("click", () => {
  void grabCookies("yt");
});
document.querySelector("#vk-grab")?.addEventListener("click", () => {
  void grabCookies("vk");
});

syncButton?.addEventListener("click", async () => {
  if (running) return;
  running = true;
  hasRun = true;
  lastStatusWasAuthPrompt = false;
  refreshSyncButton();

  resetFeed();
  setProgress(0, 0);
  updateStats({
    liked: 0,
    already_liked: 0,
    variant_matched: 0,
    not_found: 0,
    ambiguous: 0,
    errors: 0,
  });
  setStatus("Запускаю перенос: читаю медиатеку ВКонтакте и понравившиеся на YouTube Music.");

  try {
    const res = await invoke<{
      started: boolean;
      message: string;
      direction: string;
      report?: MigrationReport;
    }>("start_sync", { direction: "vk-to-youtube" });

    if (res.report) {
      const report = res.report;
      for (const result of report.results) {
        upsertResult(result);
      }
      updateFilterCounts();
      updateStats(report);
      setProgress(report.total, report.total);
    }
    setStatus(res.message);
  } catch (error) {
    setStatus(`Перенос остановился с ошибкой: ${String(error)}`);
  } finally {
    running = false;
    refreshSyncButton();
  }
});

void refreshSessions();
