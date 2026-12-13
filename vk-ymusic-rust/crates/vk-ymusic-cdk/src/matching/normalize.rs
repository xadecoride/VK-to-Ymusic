//! Нормализация строк для сравнения.

use std::collections::HashSet;

/// Теги, которые обычно не являются частью названия.
const NOISE_RE: &[&str] = &[
    "official audio", "official video", "official music video",
    "lyrics", "lyric video", "audio", "video", "hd", "hq",
    "remaster", "remastered", "full album",
];

fn strip_brackets(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth: i32 = 0;
    let mut prev = ' ';

    for ch in title.chars() {
        match ch {
            '(' | '[' | '{' => {
                depth += 1;
                if depth == 1 {
                    out.push(' ');
                }
            }
            ')' | ']' | '}' => {
                depth = (depth - 1).max(0);
                if depth == 0 {
                    out.push(' ');
                }
            }
            _ => {
                if depth == 0 {
                    out.push(ch);
                }
            }
        }
        prev = ch;
    }
    let _ = prev;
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

/// Каноническая нормализация строки для сравнения.
pub fn normalize_string(input: &str) -> String {
    let lowered = input.to_lowercase();
    let debracketed = strip_brackets(&lowered);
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
}
