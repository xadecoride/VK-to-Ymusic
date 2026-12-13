//! Многоступенчатый FuzzyMatcher.

use crate::domain::track::{Track, TrackQuery};
use crate::matching::normalize::{normalize_string, token_set};

/// Порог длительности: ±3 секунды.
const DURATION_TOLERANCE_MS: u32 = 3_000;
/// Минимальный итоговый скор для «уверенного» совпадения.
const CONFIDENT_THRESHOLD: f32 = 0.78;
/// Минимальный скор для «спорного» совпадения.
const AMBIGUOUS_THRESHOLD: f32 = 0.55;

/// Ступени сопоставления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchStage {
    /// Точное совпадение канонической строки.
    Exact,
    /// Порядок токенов совпадает, разница только в стоп-словах.
    TokenEquals,
    /// Взвешенный скор выше уверенного порога.
    HighSimilarity,
    /// Скор в зоне неоднозначности.
    Ambiguous,
    /// Не совпало.
    NoMatch,
}

#[derive(Debug, Clone)]
pub struct MatchResult {
    pub stage: MatchStage,
    pub score: f32,
    pub title_score: f32,
    pub artist_score: f32,
    pub duration_ok: bool,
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

impl FuzzyMatcher {
    /// Основная точка входа: запрос против кандидата.
    pub fn match_track(&self, query: &TrackQuery, candidate: &Track) -> MatchResult {
        let q_title = normalize_string(&query.title);
        let c_title = normalize_string(&candidate.title);

        let q_title_set = token_set(&q_title);
        let c_title_set = token_set(&c_title);

        let title_similarity = if q_title == c_title {
            1.0
        } else if q_title_set == c_title_set {
            0.95
        } else {
            token_jaccard(&q_title_set, &c_title_set)
        };

        let artist_score = self.artist_score(&query.artists, &candidate.artists);

        let duration_ok = match (query.duration_ms, candidate.duration_ms) {
            (Some(q), Some(c)) => q.abs_diff(c) <= DURATION_TOLERANCE_MS,
            _ => true, // нет данных — не штрафуем
        };

        let score = self.title_weight * title_similarity + self.artist_weight * artist_score;

        let stage = if q_title == c_title && artist_score >= 0.9 {
            MatchStage::Exact
        } else if q_title_set == c_title_set && artist_score >= 0.7 {
            MatchStage::TokenEquals
        } else if score >= CONFIDENT_THRESHOLD && (!self.require_duration || duration_ok) {
            MatchStage::HighSimilarity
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
        }
    }

    fn artist_score(&self, query_artists: &[String], candidate_artists: &[crate::domain::track::ArtistCredit]) -> f32 {
        if query_artists.is_empty() || candidate_artists.is_empty() {
            // Если данных об исполнителях нет — нейтрально.
            return 0.8;
        }

        let query_names: Vec<String> = query_artists.iter().map(|a| normalize_string(a)).collect();
        let candidate_names: Vec<String> = candidate_artists
            .iter()
            .map(|a| normalize_string(&a.name))
            .collect();

        // Основной артист запроса должен быть среди артистов кандидата.
        let primary_ok = candidate_names
            .iter()
            .any(|c| query_names.iter().any(|q| q == c));
        if !primary_ok {
            return 0.0;
        }

        let q_set: std::collections::HashSet<_> = query_names.iter().collect();
        let c_set: std::collections::HashSet<_> = candidate_names.iter().collect();

        let intersection = q_set.intersection(&c_set).count();
        let union = q_set.union(&c_set).count();

        (intersection as f32 / union.max(1) as f32).clamp(0.0, 1.0)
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

    #[test]
    fn finds_obvious_match() {
        let q = TrackQuery {
            title: "Bones".into(),
            artists: vec!["Imagine Dragons".into()],
            duration_ms: Some(200_000),
            album: None,
        };
        let c = track("Bones", &["Imagine Dragons"], 201_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Exact);
        assert!(m.score >= 0.9);
    }

    #[test]
    fn marks_different_artist_as_ambiguous() {
        // Одинаковое название, но другой артист → «спорное» совпадение
        // (например, кавер), оно должно попасть в ручной разбор.
        let q = TrackQuery {
            title: "Bones".into(),
            artists: vec!["Imagine Dragons".into()],
            duration_ms: Some(200_000),
            album: None,
        };
        let c = track("Bones", &["Other Band"], 201_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::Ambiguous);
        assert!(m.artist_score < 0.5);
    }

    #[test]
    fn rejects_completely_different_track() {
        let q = TrackQuery {
            title: "Bones".into(),
            artists: vec!["Imagine Dragons".into()],
            duration_ms: Some(200_000),
            album: None,
        };
        let c = track("Thunderstruck", &["AC/DC"], 292_000);

        let m = FuzzyMatcher::default().match_track(&q, &c);
        assert_eq!(m.stage, MatchStage::NoMatch);
    }
}
