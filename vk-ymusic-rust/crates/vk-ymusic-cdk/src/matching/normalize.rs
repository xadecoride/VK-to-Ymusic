//! Нормализация строк для сравнения.

use std::collections::HashSet;

use unicode_normalization::UnicodeNormalization;

/// Теги, которые обычно не являются частью названия.
const NOISE_RE: &[&str] = &[
    "official audio", "official video", "official music video",
    "official", "lyrics", "lyric video", "audio", "video", "hd", "hq",
    "remaster", "remastered", "full album",
];

/// Фразы-маркеры версий, которые убираем из базового названия.
/// Сами маркеры определяет `detect_variants` до нормализации.
const VARIANT_PHRASES: &[&str] = &[
    "slowed + reverb",
    "slowed and reverb",
    "slowed reverb",
    "slow + reverb",
    "slow and reverb",
    "slow reverb",
    "super slow",
    "slowed",
    "reverb",
    "sped up",
    "speed up",
    "speedup",
    "spedup",
    "nightcore",
    "bass boosted",
    "bass boost",
    "8d audio",
    "8d",
    "tiktok",
];

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
}

/// Есть ли слово среди токенов строки (чтобы live не ловил alive/deliver).
fn has_token(lower: &str, token: &str) -> bool {
    lower
        .split(|ch: char| !is_word_char(ch))
        .any(|part| part == token)
}

/// Канонические маркеры версии записи в строке.
pub fn detect_variants(input: &str) -> Vec<&'static str> {
    let lower = input.to_lowercase();
    let mut out: Vec<&'static str> = Vec::new();

    let slowed = lower.contains("slowed")
        || lower.contains("slow +")
        || lower.contains("slow and")
        || lower.contains("slow reverb")
        || lower.contains("super slow");
    if slowed {
        out.push("slowed");
    }
    if lower.contains("reverb") {
        out.push("reverb");
    }
    let sped_up = lower.contains("sped up")
        || lower.contains("speed up")
        || lower.contains("speedup")
        || lower.contains("spedup")
        || lower.contains("sped-up")
        || lower.contains("speed-up");
    if sped_up {
        out.push("sped up");
    }
    if lower.contains("nightcore") {
        out.push("nightcore");
    }
    if lower.contains("bass boost") {
        out.push("bass boosted");
    }
    if has_token(&lower, "8d") {
        out.push("8d");
    }
    if lower.contains("remix") || has_token(&lower, "rmx") {
        out.push("remix");
    }
    if lower.contains("acoustic") {
        out.push("acoustic");
    }
    if lower.contains("instrumental") {
        out.push("instrumental");
    }
    if has_token(&lower, "live") || lower.contains("live version") || lower.contains("live at") {
        out.push("live");
    }
    if lower.contains("extended") {
        out.push("extended");
    }
    if lower.contains("radio edit") {
        out.push("radio edit");
    }
    out
}

/// Убирает маркеры версии из строки, сохраняя остальные слова.
pub fn strip_variant_phrases(input: &str) -> String {
    let mut out = input.to_lowercase();
    // Длинные фразы раньше коротких.
    let mut phrases: Vec<&str> = VARIANT_PHRASES.to_vec();
    phrases.sort_by_key(|p| std::cmp::Reverse(p.len()));
    for phrase in phrases {
        out = out.replace(phrase, " ");
    }
    out
}

fn strip_brackets(title: &str) -> String {
    // Скобки с описанием версии (Remix, Live, Acoustic) сохраняем:
    // разные ремиксы не должны схлопываться в одно название.
    const KEEP_MARKERS: &[&str] = &[
        "remix",
        "rmx",
        "live",
        "acoustic",
        "instrumental",
        "extended",
        "radio edit",
    ];
    let mut out = String::with_capacity(title.len());
    let mut buf = String::new();
    let mut depth: i32 = 0;

    for ch in title.chars() {
        match ch {
            '(' | '[' | '{' => {
                if depth == 0 {
                    buf.clear();
                } else {
                    buf.push(' ');
                }
                depth += 1;
            }
            ')' | ']' | '}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        let lower = buf.to_lowercase();
                        if KEEP_MARKERS.iter().any(|m| lower.contains(m)) {
                            out.push(' ');
                            out.push_str(&buf);
                            out.push(' ');
                        } else {
                            out.push(' ');
                        }
                    } else {
                        buf.push(' ');
                    }
                }
            }
            _ => {
                if depth > 0 {
                    buf.push(ch);
                } else {
                    out.push(ch);
                }
            }
        }
    }
    if depth > 0 && !buf.trim().is_empty() {
        // Незакрытая скобка: не теряем содержимое.
        out.push(' ');
        out.push_str(&buf);
    }
    out
}

fn remove_noise_words(text: &str) -> String {
    let mut result = Vec::new();
    for word in text.split_whitespace() {
        let lower = word.to_lowercase();
        if NOISE_RE.contains(&lower.as_str()) {
            continue;
        }
        result.push(word);
    }
    result.join(" ")
}

/// Снимает диакритику: "KYLÖM" и "KYLO\u{308}M" дают одно и то же слово,
/// "ё" сравнивается с "е" (частая разница между VK и YouTube).
fn fold_diacritics(input: &str) -> String {
    input
        .nfd()
        .filter(|ch| !unicode_normalization::char::is_combining_mark(*ch))
        .collect()
}

/// Каноническая нормализация базового названия для сравнения:
/// без скобок, маркеров slowed/reverb/sped up и служебных тегов.
pub fn normalize_string(input: &str) -> String {
    let folded = fold_diacritics(input);
    let without_variants = strip_variant_phrases(&folded);
    let debracketed = strip_brackets(&without_variants);
    let mut chars: Vec<char> = Vec::new();
    for ch in debracketed.chars() {
        if ch.is_alphanumeric() || ch.is_whitespace() {
            chars.push(ch);
        } else {
            chars.push(' ');
        }
    }
    let cleaned: String = chars.into_iter().collect();
    remove_noise_words(&cleaned)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Множество токенов (для быстрого предварительного фильтра).
pub fn token_set(normalized: &str) -> HashSet<String> {
    normalized.split_whitespace().map(str::to_owned).collect()
}

/// Токены исполнителей: разделители составных строк, без служебных слов.
pub fn artist_tokens(names: &[String]) -> HashSet<String> {
    const STOP: &[&str] = &["the", "and", "feat", "ft", "featuring", "x", "vs", "de", "la"];
    let mut out = HashSet::new();
    for raw in names {
        let lower = raw.to_lowercase();
        let separated = lower
            .replace(',', " ")
            .replace('&', " ")
            .replace('/', " ")
            .replace(" feat. ", " ")
            .replace(" feat ", " ")
            .replace(" featuring ", " ")
            .replace(" ft. ", " ")
            .replace(" ft ", " ")
            .replace(" x ", " ");
        for token in normalize_string(&separated).split_whitespace() {
            if !STOP.contains(&token) && !token.is_empty() {
                out.insert(token.to_owned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_tags() {
        let a = normalize_string("Song Name (Official Audio)");
        let b = normalize_string("Song Name");
        assert_eq!(a, b);
    }

    #[test]
    fn unifies_brackets() {
        let a = normalize_string("Track [Lyrics] HD");
        let b = normalize_string("Track");
        assert_eq!(a, b);
    }

    #[test]
    fn detects_and_strips_variants() {
        assert_eq!(
            detect_variants("the weeknd - die for you (slowed + reverb)"),
            vec!["slowed", "reverb"]
        );
        assert_eq!(detect_variants("Song (Sped Up)"), vec!["sped up"]);
        assert_eq!(detect_variants("Track - speed up"), vec!["sped up"]);
        assert_eq!(normalize_string("Song (Slowed + Reverb)"), "song");
        assert_eq!(normalize_string("Song - Sped Up"), "song");
        assert_eq!(normalize_string("Song +| nightcore +| custom"), "song custom");
        assert_eq!(
            normalize_string("After Hours (The Blaze Remix)"),
            "after hours the blaze remix"
        );
        assert_eq!(normalize_string("KYLÖM"), normalize_string("KYLO\u{308}M"));
        assert_eq!(normalize_string("KYLÖM"), "kylom");
        assert_eq!(
            normalize_string("After Hours (iMAX Remix)"),
            "after hours imax remix"
        );
        assert!(detect_variants("Alive and Well").is_empty());
    }

    #[test]
    fn splits_artist_tokens() {
        let tokens = artist_tokens(&["Tech N9ne, Joey Cool, King Iso".into()]);
        assert!(tokens.contains("tech"));
        assert!(tokens.contains("n9ne"));
        assert!(tokens.contains("king"));
        assert!(tokens.contains("iso"));
        assert!(!tokens.contains("feat"));
    }
}
