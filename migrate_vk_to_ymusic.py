#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Миграция музыкальных треков из ВКонтакте в YouTube Music.

Скрипт переносит сохранённые аудиозаписи VK в раздел
«Понравившиеся» (Liked Songs) YouTube Music:

  1. получает список треков (VK API или файл tracks.txt);
  2. ищет каждый трек в YouTube Music (сначала фильтр "songs",
     затем общий поиск в качестве фоллбэка);
  3. ставит лайк на найденный трек (yt.rate_song(video_id, "LIKE")).

Надёжность:
  * прогресс через tqdm;
  * случайные паузы (по умолчанию 0.5-1.5 с) между сетевыми
    запросами — защита от троттлинга и блокировок по IP;
  * идемпотентность: прогресс сохраняется в migrated_ids.json после
    каждого трека, повторный запуск продолжает с места обрыва;
  * ненайденные треки — в not_found_tracks.txt, ошибки — в failed_tracks.txt;
  * итоговая статистика.

Подробная инструкция по авторизации — в README.md.
"""

from __future__ import annotations

import argparse
import difflib
import json
import logging
import random
import re
import sys
import time
from collections import Counter
from pathlib import Path
from typing import Any, Optional
from urllib.parse import unquote

# Всё, кроме tqdm, импортируем лениво (только при необходимости),
# чтобы `--help` работал даже без установленных зависимостей.
try:
    from tqdm import tqdm as _tqdm
except ImportError:  # pragma: no cover
    _tqdm = None

APP_NAME = "vk2ymusic"
LOG = logging.getLogger(APP_NAME)

# --- Константы по умолчанию -------------------------------------------------
DEFAULT_BROWSER_FILE = "browser.json"
DEFAULT_TRACKS_FILE = "tracks.txt"
DEFAULT_STATE_FILE = "migrated_ids.json"
DEFAULT_NOT_FOUND_FILE = "not_found_tracks.txt"
DEFAULT_FAILED_FILE = "failed_tracks.txt"

MIN_PAUSE = 0.5      # минимальная пауза между запросами, сек
MAX_PAUSE = 1.5      # максимальная пауза между запросами, сек
MATCH_THRESHOLD = 0.70  # порог схожести названий для «совпадения»
SEARCH_LIMIT = 10    # сколько результатов запрашивать у YouTube Music
VK_API_VERSION = "5.131"

# Слова/части названий, которые обычно есть в роликах, но не в песнях:
# «(Official Video)», «[Lyrics]», «HD» и т.п. — вырезаем перед сравнением.
_NOISE_RE = re.compile(
    r"(?:\([^)]*\)|\[[^\]]*\]|"
    r"\b(official\s*(?:music\s*)?video|official\s*audio|"
    r"lyrics?|audio|hq|hd|remaster(?:ed)?)\b)",
    re.IGNORECASE,
)

AUTH_HELP_TEXT = """
Авторизация YouTube Music не найдена (файл browser.json отсутствует).
Создайте его из cURL:

  1. Войдите в аккаунт Google на https://music.youtube.com.
  2. F12 (DevTools) -> вкладка Network -> фильтр "XHR" -> F5;
     кликните по запросу "browse" или "search" (music.youtube.com),
     правый клик -> Copy -> Copy as cURL.
  3. Запустите:
        python migrate_vk_to_ymusic.py --setup-curl
     вставьте строку cURL и завершите ввод строкой --end--.

В browser.json должны быть authorization и cookie с __Secure-3PAPISID
и SAPISID. Куки сессии живут несколько месяцев, затем повторите шаги.
"""


# --- Служебные функции ------------------------------------------------------

def setup_logging(verbose: bool) -> None:
    """Настройка логирования."""
    logging.basicConfig(
        level=logging.DEBUG if verbose else logging.INFO,
        format="%(asctime)s | %(levelname)-7s | %(message)s",
        datefmt="%H:%M:%S",
    )


def reconfigure_stdout() -> None:
    """Гарантируем UTF-8 в консоли Windows (кириллица)."""
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8")
        except Exception:
            pass


def normalize_for_key(text: str) -> str:
    """Ключ для дедупликации и файла состояния."""
    return re.sub(r"\s+", " ", text.lower()).strip()


def normalize_for_match(text: str) -> str:
    """Нормализация текста для сравнения названий."""
    text = _NOISE_RE.sub(" ", text or "")
    text = re.sub(r"[^\w\s]+", " ", text.lower())
    return re.sub(r"\s+", " ", text).strip()


def similarity(a: str, b: str) -> float:
    """Схожесть двух строк: 0.0 — разные, 1.0 — одинаковые."""
    return difflib.SequenceMatcher(None, a, b).ratio()


# --- Работа с YouTube Music -------------------------------------------------

def get_ytmusic(auth_path: Optional[Path]) -> Any:
    """
    Создаёт клиент YTMusic.
    Авторизация только через заголовки браузера:
    явный --auth -> browser.json.
    """
    try:
        from ytmusicapi import YTMusic
    except ImportError:
        sys.exit(
            "Библиотека ytmusicapi не установлена.\n"
            "Установите зависимости: pip install -r requirements.txt"
        )

    if auth_path is not None:
        if not auth_path.exists():
            sys.exit(f"Файл авторизации не найден: {auth_path}")
        LOG.info("Используется авторизация: %s", auth_path)
        return YTMusic(str(auth_path))

    path = Path(DEFAULT_BROWSER_FILE)
    if path.exists():
        LOG.info("Используется авторизация: %s", path.name)
        return YTMusic(str(path))

    print(AUTH_HELP_TEXT)
    sys.exit(1)


def verify_ytmusic_auth(yt: Any) -> None:
    """Быстрая проверка, что авторизация реально работает."""
    try:
        info = yt.get_account_info()
    except Exception as exc:
        msg = str(exc)
        if len(msg) > 400:
            msg = msg[:400] + " ..."
        print(
            "\nАвторизация YouTube Music не прошла проверку.\n"
            f"Ошибка: {type(exc).__name__}: {msg}\n\n"
            "Скорее всего куки сессии протухли, вы не вошли в аккаунт\n"
            "на music.youtube.com или browser.json скопирован не полностью.\n\n"
            "Что сделать:\n"
            "  1. Откройте https://music.youtube.com и войдите в аккаунт Google.\n"
            "  2. F12 -> Network -> фильтр XHR -> F5, кликните по запросу\n"
            "     'browse' или 'search' -> правый клик -> Copy as cURL.\n"
            "  3. Пересоздайте авторизацию:\n"
            "        python migrate_vk_to_ymusic.py --setup-curl\n"
            "     (вставьте свежий cURL, в конце --end--).\n"
            "  4. Убедитесь, что в browser.json есть authorization и cookie\n"
            "     с __Secure-3PAPISID и SAPISID.\n\n"
            "Если вы уверены, что браузер авторизован, а проверка всё равно\n"
            "падает — запустите с флагом --no-verify (пропуск проверки)."
        )
        sys.exit(1)
    if not info:
        print(
            "\nПредупреждение: не удалось подтвердить аккаунт.\n"
            "Продолжаем, но если запросы будут падать с ошибками\n"
            "авторизации — пересоздайте browser.json (см. выше)."
        )


def _clean_headers(headers: dict[str, str]) -> dict[str, str]:
    """
    Приводит ключи к нижнему регистру и отбрасывает служебные
    заголовки, которые библиотека игнорирует (как в её setup_browser).
    """
    ignore_keys = {"host", "content-length", "accept-encoding"}
    clean: dict[str, str] = {}
    for key, value in headers.items():
        key = key.strip().lower()
        value = value.strip()
        if key.startswith("sec") or key in ignore_keys:
            continue
        if key and value and key not in clean:
            clean[key] = value
    return clean


def parse_header_lines(lines: list[str]) -> dict[str, str]:
    """Разбирает строки вида «ключ: значение» (Request Headers)."""
    headers: dict[str, str] = {}
    for line in lines:
        stripped = line.strip()
        if not stripped or stripped.startswith(":"):  # псевдозаголовки
            continue
        if ":" not in stripped:
            continue
        key, _, value = stripped.partition(":")
        key = key.strip().lower()
        value = value.strip()
        if key and value:
            headers[key] = value
    return _clean_headers(headers)


def parse_curl_headers(curl_text: str) -> dict[str, str]:
    """
    Извлекает заголовки из строки cURL («Copy as cURL»).

    Разбираются построчно только строки вида `-H 'Имя: значение'` /
    `--header "Имя: значение"`; URL, --data-raw (тело запроса),
    --compressed и т.п. игнорируются. Построчный разбор не ломается
    о бинарные данные в --data-raw и вложенные кавычки.
    """
    headers: dict[str, str] = {}
    for raw_line in curl_text.splitlines():
        line = raw_line.strip()
        if line.endswith("\\"):
            line = line[:-1].rstrip()  # убираем перенос строки cURL
        if not (line.startswith("-H ") or line.startswith("--header ")):
            continue
        spec = line.split(None, 1)[1].strip()  # значение после флага
        if len(spec) >= 2 and spec[0] == spec[-1] and spec[0] in ("'", '"'):
            spec = spec[1:-1]  # снимаем кавычки
        if ":" in spec:
            key, _, value = spec.partition(":")
            key = key.strip().lower()
            value = value.strip()
            if key and value:
                headers[key] = value
    return _clean_headers(headers)


def _write_browser_json(headers: dict[str, str], source: str) -> None:
    """Проверяет обязательные заголовки и пишет browser.json."""
    if not headers:
        sys.exit("Не разобрано ни одного заголовка. Попробуйте снова.")

    required = {
        "authorization", "cookie", "x-goog-authuser", "x-goog-visitor-id",
    }
    missing = required - set(headers)
    if missing:
        LOG.warning(
            "Отсутствуют желательные заголовки: %s (могут быть проблемы "
            "с авторизацией)",
            ", ".join(sorted(missing)),
        )

    Path("browser.json").write_text(
        json.dumps(headers, ensure_ascii=False, indent=2, sort_keys=True),
        encoding="utf-8",
    )
    print(
        f"ОК: создан файл browser.json из {source} ({len(headers)} заголовков).\n"
        "Запускайте миграцию."
    )


def setup_browser_interactive() -> None:
    """
    Собирает заголовки браузера из терминала и пишет browser.json.

    Не зависит от версии ytmusicapi: файл — обычный JSON-словарь
    заголовков, библиотека умеет читать его во всех версиях.
    """
    print(
        "Вставьте заголовки запроса из DevTools (Request Headers)\n"
        "и завершите ввод строкой --end-- (или Ctrl+D / Ctrl+Z+Enter)."
    )
    lines: list[str] = []
    try:
        while True:
            line = input()
            if line.strip() == "--end--":
                break
            lines.append(line)
    except EOFError:
        pass

    _write_browser_json(parse_header_lines(lines), "заголовков браузера")


def setup_curl_interactive() -> None:
    """
    Собирает строку cURL («Copy as cURL») из терминала и пишет browser.json.

    Тело запроса (--data-raw — бинарные данные) и остальное игнорируются:
    нужны только заголовки -H.
    """
    print(
        "Вставьте строку cURL целиком (правый клик по запросу ->\n"
        "Copy -> Copy as cURL) и завершите ввод строкой --end--\n"
        "(или Ctrl+D / Ctrl+Z+Enter)."
    )
    lines: list[str] = []
    try:
        while True:
            line = input()
            if line.strip() == "--end--":
                break
            lines.append(line)
    except EOFError:
        pass

    curl_text = "\n".join(lines).strip()
    if not curl_text:
        sys.exit("Пустой ввод.")
    _write_browser_json(parse_curl_headers(curl_text), "cURL")


def throttled_call(
    fn,
    *args,
    min_pause: float = MIN_PAUSE,
    max_pause: float = MAX_PAUSE,
    retries: int = 2,
    **kwargs,
):
    """
    Выполняет сетевой вызов с паузой перед ним и повторами при 429.

    Пауза перед КАЖДЫМ вызовом даёт равномерную нагрузку на
    Google/VK (защита от блокировки по IP). При ошибке «429 / Too Many
    Requests / quota» — экспоненциальный бэкофф и повтор.
    """
    for attempt in range(retries + 1):
        if attempt:
            delay = min(5 * (2 ** (attempt - 1)), 60)
            LOG.warning(
                "Повтор после rate limit (попытка %d/%d) через %d с",
                attempt + 1, retries + 1, delay,
            )
            time.sleep(delay)
        else:
            # Случайная пауза между запросами: 0.5–1.5 с.
            time.sleep(random.uniform(min_pause, max_pause))
        try:
            return fn(*args, **kwargs)
        except Exception as exc:
            msg = str(exc).lower()
            is_rate_limit = (
                "429" in msg
                or "too many requests" in msg
                or "quota" in msg
            )
            if attempt < retries and is_rate_limit:
                continue
            raise


def result_title(result: dict) -> str:
    """Название трека из результата поиска YTM."""
    return str(result.get("title") or "")


def result_artist(result: dict) -> str:
    """Исполнитель из результата поиска YTM (список artists -> строка)."""
    artists = result.get("artists") or []
    names = [
        a.get("name")
        for a in artists
        if isinstance(a, dict) and a.get("name")
    ]
    if names:
        return ", ".join(names)
    return str(result.get("artist") or "")


def find_best_candidate(
    artist: str, title: str, results: list,
) -> tuple[Optional[dict], float]:
    """
    Выбирает лучший результат поиска по схожести названий.

    Возвращает (лучший результат, оценка). Если оценка ниже порога —
    вернёт (None, оценка).
    """
    q_title = normalize_for_match(title)
    q_full = normalize_for_match(f"{artist} {title}" if artist else title)

    best: tuple[Optional[dict], float] = (None, 0.0)
    for result in results:
        # Результаты без videoId (альбомы, плейлисты) лайкнуть нельзя.
        if not result.get("videoId"):
            continue
        r_title = normalize_for_match(result_title(result))
        r_full = normalize_for_match(
            f"{result_artist(result)} {result_title(result)}"
        )
        # Оценка = максимум из схожести «название-к-названию»
        # и «(исполнитель+название)-к-(исполнитель+название)».
        score = max(similarity(q_title, r_title), similarity(q_full, r_full))
        if score > best[1]:
            best = (result, score)

    if best[1] >= MATCH_THRESHOLD:
        return best
    return None, best[1]


def search_on_ytmusic(
    yt: Any,
    artist: str,
    title: str,
    min_pause: float,
    max_pause: float,
) -> tuple[Optional[dict], str]:
    """
    Поиск трека в YouTube Music.

    Стратегия:
      1. запрос «Исполнитель - Название» с фильтром filter="songs";
      2. если совпадений нет — тот же запрос, общий поиск;
      3. если всё ещё нет — запрос только по названию с фильтром,
         затем общий поиск.

    Возвращает (результат с videoId, источник) или (None, "").
    """
    queries: list[str] = []
    if artist:
        queries.append(f"{artist} - {title}")
    queries.append(title)

    for query in queries:
        # ЭТАП 1: поиск только песен (filter="songs")
        results = throttled_call(
            yt.search, query,
            filter="songs", limit=SEARCH_LIMIT,
            min_pause=min_pause, max_pause=max_pause,
        )
        hit, _ = find_best_candidate(artist, title, results)
        if hit:
            return hit, "songs"

        # ЭТАП 2: фоллбэk — общий поиск треков/видео
        results = throttled_call(
            yt.search, query,
            limit=SEARCH_LIMIT,
            min_pause=min_pause, max_pause=max_pause,
        )
        hit, _ = find_best_candidate(artist, title, results)
        if hit:
            return hit, "general"

    return None, ""


def load_liked_video_ids(yt: Any) -> set[str]:
    """
    Загружает videoId всех уже «понравившихся» треков.
    Используется только при --precheck-liked, чтобы не ставить
    повторные лайки (полезно, если файл состояния удалён).
    """
    ids: set[str] = set()
    try:
        liked = yt.get_liked_songs(limit=None)
        for track in liked.get("tracks", []):
            vid = track.get("videoId")
            if vid:
                ids.add(vid)
        LOG.info("Уже в «Понравившихся» (precheck): %d", len(ids))
    except Exception as exc:
        LOG.warning(
            "Не удалось получить список «Понравившихся»: %s "
            "(продолжаем без precheck)", exc,
        )
    return ids


# --- Работа с VK ------------------------------------------------------------

def read_curl_text(source: str) -> str:
    """Возвращает текст cURL из файла или из интерактивной вставки."""
    if source != "-":
        try:
            return Path(source).read_text(encoding="utf-8")
        except OSError as exc:
            sys.exit(f"Не удалось прочитать файл cURL {source}: {exc}")
    print(
        "Вставьте строку cURL (Copy as cURL) с любого запроса на vk.com\n"
        "и завершите ввод строкой --end-- (или Ctrl+D)."
    )
    lines: list[str] = []
    try:
        while True:
            line = input()
            if line.strip() == "--end--":
                break
            lines.append(line)
    except EOFError:
        pass
    return "\n".join(lines)


def extract_vk_token_from_curl(curl_text: str) -> Optional[str]:
    """
    Извлекает access_token (вид vk1.a....) из строки cURL.

    Ищет параметр access_token в теле запроса (--data-raw) или в URL;
    снимает url-кодирование.
    """
    match = re.search(r"access_token=([^&\s'\"]+)", curl_text)
    if not match:
        return None
    token = unquote(match.group(1)).strip()
    return token or None


def _init_vk_api(token: str):
    """Создаёт объект VK API (обработка отсутствия библиотеки)."""
    try:
        import vk_api
    except ImportError:
        sys.exit(
            "Библиотека vk-api не установлена.\n"
            "Установите зависимости: pip install -r requirements.txt\n"
            "Либо используйте выгрузку из файла: --source file"
        )
    try:
        session = vk_api.VkApi(token=token.strip(), api_version=VK_API_VERSION)
        return session.get_api()
    except Exception as exc:
        sys.exit(f"Не удалось создать сессию VK API: {exc}")


def _get_method(obj, dotted: str):
    """Достаёт метод по пути «audio.get», «likes.getList» и т.п."""
    current = obj
    for part in dotted.split("."):
        current = getattr(current, part)
    return current


def _paginate_vk(vk, method_name: str, key: str = "items",
                  step: int = 100, max_items: int = 100000, **defaults):
    """
    Ходит по страницам метода VK, пока страница не вернёт меньше step
    элементов или не наберётся max_items.
    """
    items = []
    offset = 0
    while len(items) < max_items:
        page = throttled_call(
            _get_method(vk, method_name), count=step, offset=offset, **defaults
        )
        batch = (page or {}).get(key) or []
        items.extend(batch)
        if len(batch) < step:
            break
        offset += step
    return items


def _track_from_item(item: dict) -> Optional[tuple[str, str]]:
    """(artist, title) из элемента VK, или None, если названия нет."""
    artist = str(item.get("artist") or "").strip()
    title = str(item.get("title") or "").strip()
    if title:
        return (artist, title)
    return None


def fetch_vk_tracks(token: str) -> list[tuple[str, str]]:
    """
    Скачивает добавленные аудиозаписи текущего пользователя VK
    через метод audio.get (с пагинацией). Вернёт только то, что
    отдаёт API (обычно «добавленные», без лайков/плейлистов).
    """
    vk = _init_vk_api(token)
    tracks: list[tuple[str, str]] = []
    chunk_size = 100
    offset = 0
    had_error = False

    while True:
        try:
            response = throttled_call(
                vk.audio.get, count=chunk_size, offset=offset,
            )
        except Exception as exc:
            had_error = True
            if not tracks:
                sys.exit(
                    f"Не удалось получить аудиозаписи VK: {exc}\n"
                    "Проверьте токен и права (audio). Если капча/"
                    "двухфакторка мешают — используйте --source file\n"
                    "или --vk-full (сбор из нескольких разделов)."
                )
            LOG.error("Ошибка VK audio.get (offset=%d): %s", offset, exc)
            break

        items = response.get("items") or []
        for item in items:
            pair = _track_from_item(item)
            if pair:
                tracks.append(pair)

        if len(items) < chunk_size:
            break
        offset += chunk_size

    if had_error and tracks:
        print(
            f"\n⚠️  Загрузка VK прервалась на {len(tracks)} треках "
            f"(ошибка на offset={offset}).\n"
            "Запустите миграцию ещё раз — состояние сохранится, "
            "или используйте --vk-full для сбора из всех разделов.\n",
            file=sys.stderr,
        )
    return tracks


def fetch_vk_tracks_full(token: str) -> list[tuple[str, str]]:
    """
    Собирает треки из ВСЕХ разделов «Моей музыки» VK:
      1. добавленные (audio.get);
      2. лайкнутые / «Избранное» (likes.getList(type=audio) -> audio.getById);
      3. плейлисты (audio.getPlaylists -> audio.getPlaylistById).
    Каждый раздел обрабатывается независимо: если один падает
    (ограничения/капча) — остальные всё равно загружаются.
    """
    vk = _init_vk_api(token)
    tracks: list[tuple[str, str]] = []
    seen: set[tuple[str, str]] = set()

    def add(pair):
        if pair and pair not in seen:
            seen.add(pair)
            tracks.append(pair)

    # 1) Добавленные аудиозаписи
    try:
        added = _paginate_vk(vk, "audio.get", step=100)
        for item in added:
            add(_track_from_item(item))
        LOG.info("VK: добавленные — %d", len(added))
    except Exception as exc:
        LOG.warning("VK: audio.get недоступен (%s)", exc)

    # 2) Лайкнутые (Избранное)
    try:
        likes_ids: list[str] = []
        offset = 0
        step = 100
        while True:
            page = throttled_call(
                vk.likes.getList, type="audio", count=step, offset=offset,
            )
            batch = list(page.get("items") or [])
            likes_ids.extend(batch)
            if len(batch) < step:
                break
            offset += step

        # audio.getById принимает до 200 id за вызов
        for i in range(0, len(likes_ids), 200):
            chunk = likes_ids[i:i + 200]
            try:
                got = throttled_call(
                    vk.audio.getById, audios=",".join(map(str, chunk)),
                )
            except Exception as exc:
                LOG.warning("VK: audio.getById для лайков не удался (%s)", exc)
                continue
            for item in got or []:
                add(_track_from_item(item))
        LOG.info("VK: лайкнутые — %d", len(likes_ids))
    except Exception as exc:
        LOG.warning("VK: likes.getList недоступен (%s)", exc)

    # 3) Плейлисты
    try:
        pl_response = throttled_call(vk.audio.getPlaylists, count=50)
        playlists = pl_response.get("items") if isinstance(pl_response, dict) else pl_response
        for pl in playlists or []:
            if not isinstance(pl, dict):
                continue
            try:
                detail = throttled_call(
                    vk.audio.getPlaylistById,
                    owner_id=pl.get("owner_id", ""),
                    playlist_id=pl.get("id", ""),
                )
            except Exception as exc:
                LOG.warning(
                    "VK: плейлист %s пропущен (%s)",
                    pl.get("title", "?"), exc,
                )
                continue
            for item in detail.get("audios") or []:
                add(_track_from_item(item))
        LOG.info("VK: плейлистов — %d", len(playlists or []))
    except Exception as exc:
        LOG.warning("VK: audio.getPlaylists недоступен (%s)", exc)

    return tracks


def load_tracks_from_file(path: Path) -> list[tuple[str, str]]:
    """
    Читает треки из текстового файла.

    Формат: «Исполнитель - Название» по одному на строку;
    строки с '#' в начале игнорируются; если разделителя « - » нет,
    строка считается названием без исполнителя.
    """
    if not path.exists():
        sys.exit(
            f"Файл с треками не найден: {path}\n"
            "Создайте его в формате «Исполнитель - Название» "
            "(по одному на строку) или используйте --source vk."
        )

    tracks: list[tuple[str, str]] = []
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        if " - " in line:
            artist, title = line.split(" - ", 1)
        else:
            artist, title = "", line
        artist, title = artist.strip(), title.strip()
        if not title:
            LOG.warning("Строка %d: пустое название, пропускаю", lineno)
            continue
        tracks.append((artist, title))
    return tracks


# --- Состояние (идемпотентность) -------------------------------------------

class ProgressState:
    """
    Хранит результаты обработки каждого трека в JSON-файле.

    Структура:
        {
          "version": 1,
          "tracks": {
            "artist - title": {
              "status": "liked" | "not_found" | "error",
              "attempts": 1,
              "ts": 1234567890,
              "video_id": "...",     // для liked
              "source": "songs",     // для liked
              "error": "..."         // для error
            }
          }
        }

    Файл перезаписывается атомарно (через временный файл) после
    каждого трека — обрыв сети не теряет прогресс.
    """

    def __init__(self, path: Path) -> None:
        self.path = path
        self.data: dict = {"version": 1, "tracks": {}}
        if path.exists():
            try:
                self.data = json.loads(path.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError) as exc:
                LOG.warning(
                    "Не удалось прочитать файл состояния %s: %s. "
                    "Начинаем с чистого листа.", path, exc,
                )

    @staticmethod
    def key(artist: str, title: str) -> str:
        return normalize_for_key(f"{artist} - {title}")

    def status_of(self, artist: str, title: str) -> Optional[str]:
        record = self.data["tracks"].get(self.key(artist, title))
        return record.get("status") if record else None

    def record(self, artist: str, title: str, status: str, **extra) -> None:
        """Фиксирует результат обработки трека и сохраняет состояние."""
        key = self.key(artist, title)
        previous = self.data["tracks"].get(key, {})
        entry = {
            "status": status,
            "attempts": int(previous.get("attempts", 0)) + 1,
            "ts": int(time.time()),
        }
        entry.update(extra)
        self.data["tracks"][key] = entry
        self.save()

    def save(self) -> None:
        tmp = self.path.with_name(self.path.name + ".tmp")
        try:
            tmp.write_text(
                json.dumps(self.data, ensure_ascii=False, indent=2),
                encoding="utf-8",
            )
            tmp.replace(self.path)
        except OSError as exc:
            LOG.error("Не удалось сохранить прогресс в %s: %s", self.path, exc)


# --- Сбор треков ------------------------------------------------------------

def collect_tracks(args: argparse.Namespace) -> list[tuple[str, str]]:
    """Возвращает уникальный список (исполнитель, название)."""
    if args.source == "vk":
        token = args.vk_token
        if args.vk_curl is not None:
            # Токен берём из cURL (файл или интерактивная вставка).
            curl_text = read_curl_text(args.vk_curl)
            token = extract_vk_token_from_curl(curl_text)
            if not token:
                sys.exit(
                    "В cURL не найден access_token. Проверьте, что строка "
                    "содержит --data-raw 'access_token=vk1.a....' "
                    "(запрос eventHub.getToken) или параметр access_token в URL."
                )
            LOG.info("Токен VK извлечён из cURL.")
        if not token:
            sys.exit(
                "Для источника vk укажите --vk-curl (интерактивно или\n"
                "путь к файлу) — токен извлечётся из cURL,\n"
                "либо --vk-token <TOKEN>.\n"
                "Либо используйте --source file."
            )
        if args.vk_full:
            tracks = fetch_vk_tracks_full(token)
        else:
            tracks = fetch_vk_tracks(token)
        LOG.info("Получено треков из VK: %d", len(tracks))
    else:
        tracks = load_tracks_from_file(args.tracks_file)
        LOG.info("Загружено треков из файла: %d", len(tracks))

    # Дедупликация с сохранением порядка.
    seen: set[str] = set()
    unique: list[tuple[str, str]] = []
    for artist, title in tracks:
        key = ProgressState.key(artist, title)
        if key not in seen:
            seen.add(key)
            unique.append((artist, title))
    if len(unique) != len(tracks):
        LOG.info("Убрано дублей: %d", len(tracks) - len(unique))
    return unique


# --- Отчёты и статистика ----------------------------------------------------

def write_report_files(state: ProgressState, args: argparse.Namespace) -> None:
    """Пересобирает not_found_tracks.txt и failed_tracks.txt из состояния."""
    not_found = sorted(
        key for key, rec in state.data["tracks"].items()
        if rec.get("status") == "not_found"
    )
    failed = sorted(
        key for key, rec in state.data["tracks"].items()
        if rec.get("status") == "error"
    )

    for path, lines, header in (
        (args.not_found_file, not_found,
         "# Треки, не найденные в YouTube Music (проверьте вручную)\n"),
        (args.failed_file, failed,
         "# Треки, при обработке которых произошли ошибки "
         "(см. итог и состояние)\n"),
    ):
        if str(path.parent) != ".":
            path.parent.mkdir(parents=True, exist_ok=True)
        content = header + "\n".join(lines)
        if lines:
            content += "\n"
        path.write_text(content, encoding="utf-8")
        LOG.info("Отчёт сохранён: %s (%d строк)", path, len(lines))


def print_stats(counters: Counter, args: argparse.Namespace) -> None:
    """Выводит итоговую статистику."""
    found = (
        counters["liked"] + counters["already_liked"] + counters["found_dry_run"]
    )
    print("\n===== Итог =====")
    print(f"Найдено треков:            {found}")
    print(f"  — лайкнуто:              {counters['liked']}")
    if counters["already_liked"]:
        print(f"  — уже было в лайках:     {counters['already_liked']}")
    if counters["found_dry_run"]:
        print(f"  — найдено (dry-run):     {counters['found_dry_run']}")
    print(f"Не найдено (см. {args.not_found_file.name}): {counters['not_found']}")
    print(f"Ошибки (см. {args.failed_file.name}):       {counters['error']}")
    print(f"Обработано всего:           {sum(counters.values())}")


# --- Запасной прогресс-бар (если tqdm не установлен) ------------------------

class _FallbackBar:
    """Минимальная имитация tqdm без внешних зависимостей."""

    def __init__(self, *args, **kwargs) -> None:
        self.n = 0
        self.total = kwargs.get("total", 0)

    def __enter__(self):
        return self

    def __exit__(self, *args) -> None:
        if self.n < self.total:
            print()

    def update(self, n: int = 1) -> None:
        self.n += n
        print(f"\rПрогресс: {self.n}/{self.total}", end="", flush=True)
        if self.total and self.n >= self.total:
            print()

    def set_postfix_str(self, text: str) -> None:
        pass


# --- CLI --------------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="migrate_vk_to_ymusic.py",
        description=(
            "Перенос сохранённых аудиозаписей VK в "
            "«Понравившиеся» YouTube Music."
        ),
        formatter_class=argparse.ArgumentDefaultsHelpFormatter,
    )

    parser.add_argument(
        "--source", choices=("vk", "file"), default="file",
        help="откуда брать список треков",
    )
    parser.add_argument(
        "--vk-token",
        help="user token VK (с правом audio) для --source vk",
    )
    parser.add_argument(
        "--vk-curl", nargs="?", const="-", metavar="PATH",
        help="извлечь vk access_token из cURL: путь к файлу, либо без "
        "аргумента — интерактивная вставка (автоматически включает "
        "--source vk)",
    )
    parser.add_argument(
        "--vk-full", action="store_true",
        help="собрать треки из всех разделов VK (добавленные + "
        "лайкнутые + плейлисты) вместо только audio.get",
    )
    parser.add_argument(
        "--tracks-file", default=DEFAULT_TRACKS_FILE,
        help="файл с треками («Исполнитель - Название», по одному на строку)",
    )
    parser.add_argument(
        "--auth",
        help="путь к browser.json (по умолчанию ищет автоматически)",
    )
    setup_group = parser.add_mutually_exclusive_group()
    setup_group.add_argument(
        "--setup-browser", action="store_true",
        help="однократно создать browser.json из заголовков браузера и выйти",
    )
    setup_group.add_argument(
        "--setup-curl", action="store_true",
        help="однократно создать browser.json из строки cURL (Copy as cURL) и выйти",
    )
    parser.add_argument(
        "--state-file", default=DEFAULT_STATE_FILE,
        help="файл состояния для идемпотентности",
    )
    parser.add_argument("--not-found-file", default=DEFAULT_NOT_FOUND_FILE)
    parser.add_argument("--failed-file", default=DEFAULT_FAILED_FILE)
    parser.add_argument(
        "--min-pause", type=float, default=MIN_PAUSE,
        help="минимальная пауза между запросами, сек",
    )
    parser.add_argument(
        "--max-pause", type=float, default=MAX_PAUSE,
        help="максимальная пауза между запросами, сек",
    )
    parser.add_argument(
        "--limit", type=int, default=0,
        help="обработать не более N треков за запуск (0 = все)",
    )
    parser.add_argument(
        "--retry-errors", action="store_true",
        help="повторить треки со статусом error/not_found из состояния",
    )
    parser.add_argument(
        "--precheck-liked", action="store_true",
        help="не ставить лайк, если трек уже в «Понравившихся»",
    )
    parser.add_argument(
        "--dry-run", action="store_true",
        help="только поиск, без постановки лайков",
    )
    parser.add_argument(
        "--no-verify", action="store_true",
        help="пропустить проверку авторизации YouTube Music при старте",
    )
    parser.add_argument(
        "--verbose", action="store_true",
        help="подробное логирование (DEBUG)",
    )
    return parser


# --- Главная функция --------------------------------------------------------

def main() -> None:
    reconfigure_stdout()
    args = build_parser().parse_args()
    setup_logging(args.verbose)

    if args.min_pause > args.max_pause:
        args.min_pause, args.max_pause = args.max_pause, args.min_pause

    # --vk-curl подразумевает источник VK.
    if args.vk_curl is not None:
        args.source = "vk"

    # Одноразовая настройка авторизации (создаёт browser.json и завершает работу).
    if args.setup_browser or args.setup_curl:
        if args.setup_curl:
            setup_curl_interactive()
        else:
            setup_browser_interactive()
        return

    # --- Авторизация YouTube Music ---
    yt = get_ytmusic(Path(args.auth) if args.auth else None)
    if not args.no_verify:
        verify_ytmusic_auth(yt)

    # --- Состояние (идемпотентность) ---
    args.state_file = Path(args.state_file)
    args.not_found_file = Path(args.not_found_file)
    args.failed_file = Path(args.failed_file)
    args.tracks_file = Path(args.tracks_file)
    state = ProgressState(args.state_file)

    # --- Список треков ---
    tracks = collect_tracks(args)
    if not tracks:
        sys.exit(
            "Не найдено ни одного трека. Проверьте источник "
            "(файл/токен) и повторите."
        )

    # --- Фильтрация по состоянию (пропускаем уже обработанное) ---
    todo: list[tuple[str, str]] = []
    for artist, title in tracks:
        status = state.status_of(artist, title)
        if status == "liked":
            continue
        if status in ("error", "not_found") and not args.retry_errors:
            continue
        todo.append((artist, title))

    if args.limit > 0:
        todo = todo[: args.limit]

    LOG.info(
        "Всего уникальных треков: %d | осталось обработать: %d",
        len(tracks), len(todo),
    )
    if not todo:
        print("Всё уже обработано (состояние актуально). Выход.")
        return

    # --- Опциональная проверка уже лайкнутых ---
    liked_ids: set[str] = set()
    if args.precheck_liked:
        liked_ids = load_liked_video_ids(yt)

    counters = Counter()
    bar_class = _tqdm if _tqdm is not None else _FallbackBar

    with bar_class(total=len(todo), desc="Миграция", unit="трек", ncols=100) as bar:
        for artist, title in todo:
            display = f"{artist} - {title}".strip(" -")
            bar.set_postfix_str(display[:42])
            try:
                hit, source = search_on_ytmusic(
                    yt, artist, title, args.min_pause, args.max_pause,
                )
                video_id = hit.get("videoId") if hit else None

                if video_id:
                    if video_id in liked_ids:
                        # Уже лайкнуто — просто фиксируем результат.
                        state.record(
                            artist, title, "liked",
                            video_id=video_id, source=source,
                            note="already-liked",
                        )
                        counters["already_liked"] += 1
                    elif args.dry_run:
                        # Сухой прогон: ничего не лайкаем.
                        state.record(
                            artist, title, "liked",
                            video_id=video_id, source=source,
                            note="dry-run",
                        )
                        counters["found_dry_run"] += 1
                    else:
                        throttled_call(
                            yt.rate_song, video_id, "LIKE",
                            min_pause=args.min_pause,
                            max_pause=args.max_pause,
                        )
                        state.record(
                            artist, title, "liked",
                            video_id=video_id, source=source,
                        )
                        counters["liked"] += 1
                        LOG.debug("Лайкнут: %s", display)
                else:
                    state.record(artist, title, "not_found")
                    counters["not_found"] += 1
                    LOG.debug("Не найден: %s", display)

            except Exception as exc:
                # Сетевая ошибка / троттлинг / отказ API: фиксируем.
                LOG.error("Ошибка при обработке «%s»: %s", display, exc)
                state.record(artist, title, "error", error=str(exc)[:500])
                counters["error"] += 1

            bar.update(1)

    write_report_files(state, args)
    print_stats(counters, args)


if __name__ == "__main__":
    main()
