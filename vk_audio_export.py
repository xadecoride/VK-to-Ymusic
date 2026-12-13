#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
Экспорт аудиозаписей VK в tracks.txt через куки браузера (без токена).

Как это работает: скрипт берёт заголовки/cookie из cURL-команды
(правый клик по любому запросу на vk.com -> Copy -> Copy as cURL)
и обращается к внутреннему AJAX-эндпоинту VK /al_audio.php, как это
делает сам сайт. Это НЕофициальный способ; VK может менять протокол,
поэтому при ошибках остаётся запасной вариант — заполнить tracks.txt вручную.

Использование:
    # 1) вариант: cURL лежит в файле, owner_id указан явно
    python vk_audio_export.py curl.txt --owner-id 123456789 --output tracks.txt

    # 2) вариант: интерактивная вставка cURL в терминал
    python vk_audio_export.py
    # -> вставьте строку cURL, в конце введите --end--

После создания tracks.txt запустите миграцию:
    python migrate_vk_to_ymusic.py --source file --tracks-file tracks.txt
"""

from __future__ import annotations

import argparse
import json
import re
import sys

import requests

PAGE_SIZE = 1000  # столько треков отдаёт al_audio.php за один запрос
MAX_TRACKS = 100000  # защита от бесконечного цикла
AUDIO_URL = "https://vk.com/al_audio.php"


def read_curl_text(path: str | None) -> str:
    """Читает cURL из файла или из интерактивной вставки."""
    if path:
        with open(path, encoding="utf-8") as f:
            return f.read()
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


def parse_curl_headers(curl_text: str) -> dict[str, str]:
    """Извлекает заголовки -H 'Имя: значение' из строки cURL."""
    headers: dict[str, str] = {}
    for raw_line in curl_text.splitlines():
        line = raw_line.rstrip().rstrip("\\").strip()
        if not (line.startswith("-H ") or line.startswith("--header ")):
            continue
        spec = line.split(None, 1)[1].strip()
        if len(spec) >= 2 and spec[0] == spec[-1] and spec[0] in ("'", '"'):
            spec = spec[1:-1]
        if ":" in spec:
            key, _, value = spec.partition(":")
            key = key.strip().lower()
            value = value.strip()
            if key and value:
                headers[key] = value
    return headers


def extract_owner_id(headers: dict[str, str], arg: str | None) -> str | None:
    """Владелец аудиозаписей: из --owner-id или из URL реферера."""
    if arg:
        return arg.strip()
    m = re.search(r"/audios(\d+)", headers.get("referer", ""))
    if m:
        return m.group(1)
    return None


def fetch_audio_pages(session: requests.Session, owner_id: str) -> list[tuple[str, str]]:
    """
    Тянет аудиозаписи через al_audio.php батчами.

    Ответ — невалидный JSON с префиксом <!--}-->; достаём из него пары
    artist/title регулярками (порядок в выдаче сохраняется).
    """
    tracks: list[tuple[str, str]] = []
    offset = 0

    while offset < MAX_TRACKS:
        resp = session.post(
            AUDIO_URL,
            data={
                "al": "1",
                "offset": str(offset),
                "length": str(PAGE_SIZE),
                "type": "all",
                "owner_id": owner_id,
                "playlist_id": "-1",
            },
            timeout=30,
        )
        resp.raise_for_status()

        text = resp.text
        idx = text.find("<!--}-->")
        if idx != -1:
            text = text[idx + 8:]

        artists = re.findall(r'"artist"\s*:\s*"((?:[^"\\]|\\.)*)"', text)
        titles = re.findall(r'"title"\s*:\s*"((?:[^"\\]|\\.)*)"', text)

        batch: list[tuple[str, str]] = []
        for artist, title in zip(artists, titles):
            artist = json.loads(f'"{artist}"')
            title = json.loads(f'"{title}"')
            batch.append((artist.strip(), title.strip()))

        # Дубликаты внутри страницы убираем, сохраняя порядок.
        seen: set[tuple[str, str]] = set()
        for item in batch:
            if item not in seen:
                seen.add(item)
                tracks.append(item)

        if len(batch) < PAGE_SIZE:
            break
        offset += PAGE_SIZE
        print(f"  ...загружено {len(tracks)} треков", file=sys.stderr)

    return tracks


def write_tracks(tracks: list[tuple[str, str]], output: str) -> None:
    with open(output, "w", encoding="utf-8") as f:
        f.write("# Сгенерировано vk_audio_export.py\n")
        for artist, title in tracks:
            f.write(f"{artist} - {title}\n")


def main() -> None:
    parser = argparse.ArgumentParser(
        description="Экспорт аудиозаписей VK в tracks.txt через куки браузера",
    )
    parser.add_argument("curl_file", nargs="?", default=None,
                        help="файл со строкой cURL (если не задан — интерактивно)")
    parser.add_argument("--owner-id", default=None,
                        help="ваш VK ID (если не в реферере cURL)")
    parser.add_argument("--output", default="tracks.txt",
                        help="файл для записи (по умолчанию tracks.txt)")
    args = parser.parse_args()

    curl_text = read_curl_text(args.curl_file)
    if not curl_text.strip():
        sys.exit("Пустой ввод cURL.")
    headers = parse_curl_headers(curl_text)

    owner_id = extract_owner_id(headers, args.owner_id)
    if not owner_id:
        sys.exit(
            "Не удалось определить VK ID. Укажите --owner-id 123456789 "
            "(число из https://vk.com/audios123456789)"
        )

    # Проверяем, что в куках есть сессия.
    cookie = headers.get("cookie", "")
    if not re.search(r"remixsid", cookie, re.I):
        print(
            "Предупреждение: в Cookie нет remixsid — похоже, вы не вошли в "
            "VK или скопировали не тот запрос.",
            file=sys.stderr,
        )

    session = requests.Session()
    session.headers.update(headers)
    # Эти заголовки обязательны для al_audio.php.
    session.headers.setdefault("X-Requested-With", "XMLHttpRequest")
    session.headers.setdefault("Origin", "https://vk.com")
    session.headers.setdefault("Referer", f"https://vk.com/audios{owner_id}")

    print(f"Загружаю аудиозаписи (owner_id={owner_id})...")
    try:
        tracks = fetch_audio_pages(session, owner_id)
    except Exception as exc:
        sys.exit(
            f"Не удалось загрузить аудиозаписи: {exc}\n"
            "Проверьте куки (повторите копирование cURL) или заполните "
            "tracks.txt вручную."
        )

    if not tracks:
        sys.exit(
            "Треков не найдено. Возможно, куки устарели, страница "
            "аудиозаписей закрыта или VK изменил протокол."
        )

    write_tracks(tracks, args.output)
    print(f"ОК: экспортировано {len(tracks)} треков -> {args.output}")
    print(f"Дальше запустите: python migrate_vk_to_ymusic.py --source file --tracks-file {args.output}")


if __name__ == "__main__":
    main()
