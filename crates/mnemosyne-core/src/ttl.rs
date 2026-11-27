//! Time-to-live classes. Volatile questions expire in minutes, definitions last a month.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// TTL class of a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtlClass {
    /// Prices, news, "today": 10 minutes.
    Volatile,
    /// Everything else: 7 days.
    Default,
    /// Definitions and how-tos: 30 days.
    Static,
}

impl TtlClass {
    /// Lifetime in seconds.
    pub fn seconds(self) -> u64 {
        match self {
            TtlClass::Volatile => 10 * 60,
            TtlClass::Default => 7 * 24 * 3600,
            TtlClass::Static => 30 * 24 * 3600,
        }
    }

    /// Stable label.
    pub fn label(self) -> &'static str {
        match self {
            TtlClass::Volatile => "volatile",
            TtlClass::Default => "default",
            TtlClass::Static => "static",
        }
    }
}

/// Default volatile patterns (matched case-insensitively on the normalised prompt).
pub const DEFAULT_VOLATILE: &[&str] = &[
    r"\bprices?\b",
    r"\bcosts?\b",
    r"\btoday\b",
    r"\bnow\b",
    r"\blatest\b",
    r"\bcurrent(ly)?\b",
    r"\bstocks?\b",
    r"\bweather\b",
    r"\bnews\b",
    r"\bscores?\b",
    r"\bprix\b",
    r"\baujourd'hui\b",
    r"\bactuel(le)?s?\b",
];

/// Default static patterns.
pub const DEFAULT_STATIC: &[&str] = &[
    r"\bhow to\b",
    r"\bwhat is\b",
    r"\bwhat's\b",
    r"\bdefine\b",
    r"\bdefinition\b",
    r"\bexplain\b",
    r"\bdifference between\b",
    r"\bcomment\b",
    r"\bqu'est-ce\b",
];

/// Compiled TTL rules. Volatile wins over static, static over default.
#[derive(Debug, Clone)]
pub struct TtlRules {
    volatile: Vec<Regex>,
    static_: Vec<Regex>,
}

fn compile(patterns: &[impl AsRef<str>]) -> Result<Vec<Regex>, regex::Error> {
    patterns
        .iter()
        .map(|p| RegexBuilder::new(p.as_ref()).case_insensitive(true).build())
        .collect()
}

impl TtlRules {
    /// Build rules from configurable pattern lists.
    pub fn new(
        volatile: &[impl AsRef<str>],
        static_: &[impl AsRef<str>],
    ) -> Result<Self, regex::Error> {
        Ok(TtlRules {
            volatile: compile(volatile)?,
            static_: compile(static_)?,
        })
    }

    /// Classify a prompt.
    pub fn classify(&self, text: &str) -> TtlClass {
        let lower = crate::normalize::normalize(text).lower;
        if self.volatile.iter().any(|r| r.is_match(&lower)) {
            TtlClass::Volatile
        } else if self.static_.iter().any(|r| r.is_match(&lower)) {
            TtlClass::Static
        } else {
            TtlClass::Default
        }
    }
}

impl Default for TtlRules {
    #[allow(clippy::expect_used)] // built-in patterns, covered by the unit tests
    fn default() -> Self {
        TtlRules::new(DEFAULT_VOLATILE, DEFAULT_STATIC).expect("valid built-in TTL patterns")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        let r = TtlRules::default();
        assert_eq!(r.classify("What is the price of gold?"), TtlClass::Volatile);
        assert_eq!(
            r.classify("Quel temps fait-il aujourd'hui ?"),
            TtlClass::Volatile
        );
        assert_eq!(r.classify("What is a monad?"), TtlClass::Static);
        assert_eq!(
            r.classify("Explain the difference between TCP and UDP"),
            TtlClass::Static
        );
        assert_eq!(r.classify("Qu'est-ce qu'un ETF ?"), TtlClass::Static);
        assert_eq!(r.classify("Write a haiku about rain"), TtlClass::Default);
        assert_eq!(TtlClass::Volatile.seconds(), 600);
        assert_eq!(TtlClass::Static.seconds(), 2_592_000);
    }

    #[test]
    fn rules_are_configurable() {
        let r = TtlRules::new(&["\\bodds\\b"], &[] as &[&str]).unwrap();
        assert_eq!(r.classify("What are the odds"), TtlClass::Volatile);
        assert_eq!(r.classify("What is the price"), TtlClass::Default);
        assert!(TtlRules::new(&["("], &[] as &[&str]).is_err());
    }
}
