//! Матчинг треков: нормализация, токенизация, взвешенный скор.

pub mod normalize;
pub mod score;

pub use score::FuzzyMatcher;
