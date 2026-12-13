//! Разбор cURL-команд («Copy as cURL» из DevTools) — как в Python-версии:
//! YouTube Music: только заголовки `-H`; VK: `access_token` из тела/URL.

use std::collections::HashMap;

/// Извлекает заголовки `-H 'Имя: значение'` / `--header "Имя: значение"`.
/// URL, `--data-raw` (тело, часто бинарное) и прочее игнорируются.
pub fn parse_curl_headers(curl_text: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    for raw_line in curl_text.lines() {
        let mut line = raw_line.trim().to_owned();
        if line.ends_with('\\') {
            line.pop();
            line = line.trim_end().to_owned();
        }
        let spec = if let Some(rest) = line.strip_prefix("-H ") {
            rest.trim()
        } else if let Some(rest) = line.strip_prefix("--header ") {
            rest.trim()
        } else {
            continue;
        };
        let spec = strip_quotes(spec);
        if let Some((key, value)) = spec.split_once(':') {
            let key = key.trim().to_lowercase();
            let value = value.trim().to_owned();
            if !key.is_empty() && !value.is_empty() {
                headers.entry(key).or_insert(value);
            }
        }
    }
    headers
}

fn strip_quotes(spec: &str) -> &str {
    let bytes = spec.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
            || (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"'))
    {
        &spec[1..spec.len() - 1]
    } else {
        spec
    }
}

/// Ищет `access_token=...` в теле/URL cURL (вид `vk1.a....`), снимает %-кодирование.
pub fn extract_vk_access_token(curl_text: &str) -> Option<String> {
    let marker = "access_token=";
    let start = curl_text.find(marker)? + marker.len();
    let rest = &curl_text[start..];
    let end = rest
        .find(|c: char| c == '&' || c.is_whitespace() || c == '\'' || c == '"')
        .unwrap_or(rest.len());
    let raw = &rest[..end];
    let decoded = percent_decode(raw);
    let token = decoded.trim().to_owned();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Достаёт значение куки по имени из строки Cookie.
pub fn cookie_value<'a>(cookie_header: &'a str, name: &str) -> Option<&'a str> {
    cookie_header.split(';').find_map(|part| {
        let part = part.trim();
        part.strip_prefix(&format!("{name}="))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headers_and_ignores_body() {
        let curl = "curl 'https://music.youtube.com/youtubei/v1/browse' \\\n  -H 'Authorization: SAPISIDHASH abc' \\\n  -H 'Cookie: SAPISID=xyz; SID=1' \\\n  --data-raw $'\\x1f\\x8b binary'";
        let h = parse_curl_headers(curl);
        assert_eq!(h.get("authorization").map(String::as_str), Some("SAPISIDHASH abc"));
        assert_eq!(h.get("cookie").map(String::as_str), Some("SAPISID=xyz; SID=1"));
    }

    #[test]
    fn extracts_vk_token() {
        let curl = "curl 'https://web.api.vk.ru/method/eventHub.getToken' --data-raw 'access_token=vk1.a.AbC-123_xYz&v=5.289'";
        assert_eq!(
            extract_vk_access_token(curl).as_deref(),
            Some("vk1.a.AbC-123_xYz")
        );
    }

    #[test]
    fn decodes_percent_token() {
        let curl = "--data-raw 'access_token=vk1.a.%D0%90bc'";
        assert_eq!(extract_vk_access_token(curl).as_deref(), Some("vk1.a.Аbc"));
    }

    #[test]
    fn finds_cookie() {
        assert_eq!(cookie_value("SID=1; SAPISID=xyz; A=B", "SAPISID"), Some("xyz"));
        assert_eq!(cookie_value("SID=1", "SAPISID"), None);
    }
}
