//! Многоступенчатый FuzzyMatcher.

use crate::domain::track::{Track, TrackQuery};
use crate::matching::normalize::{
    artist_tokens, detect_variants, normalize_string, token_set,
};

/// Порог длительности: ±3 секунды.
const DURATION_TOLERANCE_MS: u32 = 3_000;
/// Минимальный итоговый скор для «уверенного» совпадения.
const CONFIDENT_THRESHOLD: f32 = 0.78;
/// Минимальный скор для «спорного» совпадения.
const AMBIGUOUS_THRESHOLD: f32 = 0.55;

/// Ступени сопоставления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchStage {
    /// Точное совпадение канонической строки и версии.
    Exact,
    /// Порядок токенов совпадает, разница только в стоп-словах.
    TokenEquals,
    /// Взвешенный скор выше уверенного порога.
    HighSimilarity,
    /// Уверенное совпадение с другой версией (slowed/reverb/sped up)
    /// или с загрузкой, где артист и название указаны в заголовке.
    Variant,
    /// Скор в зоне неоднозначности.
    Ambiguous,
    /// Не совпало.
    NoMatch,
}

impl MatchStage {
    pub fn rank(self) -> u8 {
        match self {
            MatchStage::Exact => 5,
            MatchStage::TokenEquals => 4,
            MatchStage::HighSimilarity => 3,
            MatchStage::Variant => 2,
            MatchStage::Ambiguous => 1,
            MatchStage::NoMatch => 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatchResult {
    pub stage: MatchStage,
    pub score: f32,
    pub title_score: f32,
    pub artist_score: f32,
    pub duration_ok: bool,
    pub query_variant: Option<String>,
    pub candidate_variant: Option<String>,
    pub title_contains_artist: bool,
}

impl MatchResult {
    /// Уверенное совпадение, которое можно лайкать.
    pub fn is_confident(&self) -> bool {
        matches!(
            self.stage,
            MatchStage::Exact
                | MatchStage::TokenEquals
                | MatchStage::HighSimilarity
                | MatchStage::Variant
        )
    }

    /// Версия кандидата отличается от версии запроса или это вариант-загрузка.
    pub fn found_other_version(&self) -> bool {
        self.stage == MatchStage::Variant
            || (self.candidate_variant.is_some()
                && self.candidate_variant != self.query_variant)
    }
}

pub struct FuzzyMatcher {
    /// Вес названия в итоговом скоре.
    pub title_weight: f32,
    /// Вес исполнителей.
    pub artist_weight: f32,
    /// Требовать ли совпадение длительности (±3с).
    pub require_duration: bool,
    /// Флаг: выводить отладочную информацию.
    pub debug: bool,
}

impl Default for FuzzyMatcher {
    fn default() -> Self {
        Self {
            title_weight: 0.7,
            artist_weight: 0.3,
            require_duration: true,
            debug: false,
        }
    }
}

fn variant_join(variants: &[&str]) -> Option<String> {
    if variants.is_empty() {
        None
    } else {
        Some(variants.join(" + "))
    }
}

/// Маркер именно формата записи, а не другой версии/ремикса.
fn is_format_marker(variant: &str) -> bool {
    matches!(
        variant,
        "slowed" | "reverb" | "sped up" | "nightcore" | "bass boosted" | "8d" | "tiktok"
    )
}

impl FuzzyMatcher {
    /// Основная точка входа: запрос против кандидата.
    pub fn match_track(&self, query: &TrackQuery, candidate: &Track) -> MatchResult {
        let q_title = normalize_string(&query.title);
        let c_title = normalize_string(&candidate.title);

        let q_title_set = token_set(&q_title);
        let c_title_set = token_set(&c_title);

        let q_variants = detect_variants(&query.title);
        let c_variants = detect_variants(&candidate.title);
        let query_variant = variant_join(&q_variants);
        let candidate_variant = variant_join(&c_variants);
        let query_has_variant = !q_variants.is_empty();
        let candidate_has_variant = !c_variants.is_empty();
        let same_variant = query_variant == candidate_variant;

        let candidate_artist_names: Vec<String> = candidate
            .artists
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let q_artist_tokens = artist_tokens(&query.artists);
        let c_artist_tokens = artist_tokens(&candidate_artist_names);

        // Заголовок может начинаться с "Artist - ". Это нормально для
        // пользовательских загрузок slowed/reverb/sped up, но лишние
        // слова (другие артисты, mashup, cover) не пропускаем.
        let query_title_in_candidate = !q_title_set.is_empty()
            && q_title_set.iter().all(|t| c_title_set.contains(t));
        let extra_title_tokens: Vec<&String> =
            c_title_set.difference(&q_title_set).collect();
        let artist_prefixed_title = query_title_in_candidate
            && !q_artist_tokens.is_empty()
            && !extra_title_tokens.is_empty()
            && extra_title_tokens.iter().all(|t| {
                q_artist_tokens.contains(*t)
                    || matches!(t.as_str(), "the" | "and" | "a" | "of")
            })
            && extra_title_tokens.iter().any(|t| q_artist_tokens.contains(*t));

        let title_similarity = if q_title == c_title {
            1.0
        } else if q_title_set == c_title_set {
            0.97
        } else if artist_prefixed_title {
            0.98
        } else if query_title_in_candidate {
            // Все слова запроса есть в длинном заголовке: F1 по токенам.
            let precision = 1.0_f32;
            let recall = q_title_set.len() as f32 / c_title_set.len().max(1) as f32;
            let f1 = 2.0 * precision * recall / (precision + recall).max(1e-6);
            f1
        } else if !c_title_set.is_empty() && c_title_set.iter().all(|t| q_title_set.contains(t)) {
            let ratio = c_title_set.len() as f32 / q_title_set.len().max(1) as f32;
            (0.82 + 0.1 * ratio).min(0.92)
        } else {
            let jaccard = token_jaccard(&q_title_set, &c_title_set);
            let jw = strsim::jaro_winkler(&q_title, &c_title) as f32;
            jaccard.max(jw * 0.88)
        };

        let artist_score = self.artist_score_from_tokens(&q_artist_tokens, &c_artist_tokens);

        let duration_ok = match (query.duration_ms, candidate.duration_ms) {
            (Some(q), Some(c)) => q.abs_diff(c) <= DURATION_TOLERANCE_MS,
            _ => true, // нет данных - не штрафуем
        };

        let score = self.title_weight * title_similarity
            + self.artist_weight * artist_score;

        let artist_ok = artist_score >= 0.65;
        let base_title_match = title_similarity >= 0.9;
        // Загрузка вида "Artist - Title (slowed + reverb)" с uploader в артистах.
        let uploader_variant = artist_prefixed_title && base_title_match;
        let candidate_only_format_variants = candidate_has_variant
            && c_variants.iter().all(|v| is_format_marker(v));

        let same_variant_confident = base_title_match
            && duration_ok
            && same_variant
            && (artist_ok || uploader_variant);

        let stage = if q_title == c_title
            && artist_score >= 0.9
            && same_variant
            && duration_ok
        {
            MatchStage::Exact
        } else if q_title_set == c_title_set
            && artist_score >= 0.7
            && same_variant
            && duration_ok
        {
            MatchStage::TokenEquals
        } else if same_variant_confident && score >= CONFIDENT_THRESHOLD {
            MatchStage::HighSimilarity
        } else if !query_has_variant
            && candidate_only_format_variants
            && (artist_ok || uploader_variant)
            && base_title_match
        {
            // Обычный релиз ищем в другом формате: slowed/reverb/sped up.
            MatchStage::Variant
        } else if query_has_variant
            && candidate_has_variant
            && same_variant
            && (artist_ok || uploader_variant)
            && base_title_match
        {
            MatchStage::Variant
        } else if !query_has_variant
            && uploader_variant
            && same_variant
            && duration_ok
        {
            // UGC-загрузка без пометок версии, где артист и название в заголовке.
            MatchStage::Variant
        } else if query_has_variant
            && !candidate_has_variant
            && base_title_match
            && artist_ok
        {
            // Запрос с пометкой версии, а кандидат - базовый релиз:
            // это не то же самое исполнение, оставляем на ручной разбор.
            MatchStage::Ambiguous
        } else if score >= AMBIGUOUS_THRESHOLD {
            MatchStage::Ambiguous
        } else {
            MatchStage::NoMatch
        };

        MatchResult {
            stage,
            score,
            title_score: title_similarity,
            artist_score,
            duration_ok,
            query_variant,
            candidate_variant,
            title_contains_artist: artist_prefixed_title,
        }
    }

    fn artist_score_from_tokens(
        &self,
        query_tokens: &std::collections::HashSet<String>,
        candidate_tokens: &std::collections::HashSet<String>,
    ) -> f32 {
        if query_tokens.is_empty() || candidate_tokens.is_empty() {
            // Если данных об исполнителях нет - нейтрально.
            return 0.8;
        }
        let intersection = query_tokens.intersection(candidate_tokens).count() as f32;
        if intersection == 0.0 {
            return 0.0;
        }
        let recall_query = intersection / query_tokens.len() as f32;
        let recall_candidate = intersection / candidate_tokens.len() as f32;
        let base = 0.75 * recall_query + 0.25 * recall_candidate;
        // Один список артистов - подмножество другого (VK часто хранит
        // полный состав, YouTube-релиз только основных, и наоборот).
        let query_subset = query_tokens.is_subset(candidate_tokens);
        let candidate_subset = candidate_tokens.is_subset(query_tokens);
        if query_subset || candidate_subset {
            let ratio = intersection
                / query_tokens
                    .len()
                    .max(candidate_tokens.len())
                    .max(1) as f32;
            base.max(0.72 + 0.23 * ratio)
        } else {
            base
        }
    }
}

fn token_jaccard(a: &std::collections::HashSet<String>, b: &std::collections::HashSet<String>) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let intersection = a.intersection(b).count();
    let union = a.union(b).count();
    intersection as f32 / union.max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::track::{ArtistCredit, ArtistRole, TrackKey, TrackVersion};
    use crate::provider::ProviderId;

    fn track(title: &str, artists: &[&str], duration_ms: u32) -> Track {
        Track {
            key: TrackKey {
                provider: ProviderId::Vk,
                remote_id: "x".into(),
                namespace: None,
            },
            title: title.to_string(),
            artists: artists
                .iter()
                .map(|a| ArtistCredit {
                    name: a.to_string(),
                    provider_artist_id: None,
                    role: ArtistRole::Primary,
                })
                .collect(),
            album: None,
            duration_ms: Some(duration_ms),
            isrc: None,
            version: TrackVersion::Studio,
            explicit: None,
            available: true,
        }
    }

    fn query(title: &str, artists: &[&str], duration_ms: u32) -> TrackQuery {
        TrackQuery {
            title: title.into(),
            artists: artists.iter().map(|a| a.to_string()).collect(),
            duration_ms: Some(duration_ms),
            album: None,
        }
    }

    #[test]
    fn finds_obvious_match() {
        let q = query("Bones", &["Imagine Dragons"], 200_000);
        let c = track("Bones", &["Imagine Dragons"], 201_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Exact);
        assert!(m.score >= 0.9);
    }

    #[test]
    fn marks_different_artist_as_ambiguous() {
        // Одинаковое название, но другой артист: ручной разбор.
        let q = query("Bones", &["Imagine Dragons"], 200_000);
        let c = track("Bones", &["Other Band"], 201_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Ambiguous);
        assert!(m.artist_score < 0.5);
    }

    #[test]
    fn rejects_completely_different_track() {
        let q = query("Bones", &["Imagine Dragons"], 200_000);
        let c = track("Thunderstruck", &["AC/DC"], 292_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::NoMatch);
    }

    #[test]
    fn matches_variant_upload_with_artist_in_title() {
        let q = query("Die For You", &["The Weeknd"], 260_000);
        let c = track(
            "the weeknd - die for you (slowed + reverb)",
            &["invictus"],
            331_000,
        );
        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Variant);
        assert!(m.found_other_version());
        assert_eq!(m.candidate_variant.as_deref(), Some("slowed + reverb"));
    }

    #[test]
    fn matches_official_variant_upload_by_artist() {
        let q = query("Save Your Tears", &["The Weeknd"], 215_000);
        let c = track("Save Your Tears (Sped Up)", &["The Weeknd"], 180_000);
        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Variant);
    }

    #[test]
    fn handles_multi_artist_strings() {
        let q = query("Face Off", &["Tech N9ne, Joey Cool, King Iso, Dwayne Johnson"], 220_000);
        let c = track(
            "Face Off",
            &["Tech N9ne", "Joey Cool", "King Iso", "Dwayne Johnson"],
            220_000,
        );
        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Exact);
    }

    #[test]
    fn query_variant_does_not_auto_match_base_release() {
        let q = query("Me Gustas Tu (speed up)", &["Manu Chao"], 205_000);
        let c = track("Me Gustas Tu", &["Manu Chao"], 241_000);
        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Ambiguous);
    }
}
