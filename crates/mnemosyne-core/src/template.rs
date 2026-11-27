//! Templates: the meaning of a prompt with its exact facts taken out.
//!
//! Each slot span is replaced by `{KIND}`, whitespace is collapsed, text is lowercased and
//! trailing punctuation is stripped. "What is the refund policy for France?" becomes
//! `what is the refund policy for {COUNTRY}`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use xxhash_rust::xxh3::xxh3_64;

use crate::normalize::{lower_aligned, normalize, Normalized};
use crate::slots::{extract_normalized, Slots};

/// A prompt split into its template and its slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    /// The template text, for example `what is the refund policy for {COUNTRY}`.
    pub text: String,
    /// The exact facts that were taken out.
    pub slots: Slots,
    /// The normalised prompt the slot spans refer to.
    pub normalized: Normalized,
}

const TRAILING: &[char] = &['.', ',', ';', ':', '!', '?', '…', '¿', '¡', ' '];

fn collapse(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for w in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out.trim_end_matches(TRAILING).to_string()
}

/// Lowercase everything except `{KIND}` placeholders.
fn lower_outside_placeholders(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('{') {
        out.push_str(&lower_aligned(&rest[..open]));
        let tail = &rest[open..];
        match tail.find('}') {
            Some(close)
                if tail[1..close]
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_') =>
            {
                out.push_str(&tail[..=close]);
                rest = &tail[close + 1..];
            }
            _ => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(&lower_aligned(rest));
    out
}

/// Render the template text of a normalised prompt and its slots.
pub fn render(norm: &Normalized, slots: &Slots) -> String {
    let mut spans: Vec<(usize, usize, &'static str)> = slots
        .items
        .iter()
        .map(|s| (s.span.0, s.span.1, s.kind.name()))
        .collect();
    spans.sort_unstable();
    let mut out = String::with_capacity(norm.lower.len());
    let mut last = 0;
    for (start, end, name) in spans {
        if start < last {
            continue;
        }
        out.push_str(&lower_outside_placeholders(&norm.text[last..start]));
        out.push('{');
        out.push_str(name);
        out.push('}');
        last = end;
    }
    out.push_str(&lower_outside_placeholders(&norm.text[last..]));
    let mut text = collapse(&out);
    // Normalising can expose a new compatibility form; iterate to a fixed point.
    for _ in 0..4 {
        let again = collapse(&lower_outside_placeholders(&normalize(&text).text));
        if again == text {
            break;
        }
        text = again;
    }
    text
}

/// Split `input` into its template and slots.
pub fn analyze(input: &str) -> Template {
    let normalized = normalize(input);
    let slots = extract_normalized(&normalized);
    let text = render(&normalized, &slots);
    Template {
        text,
        slots,
        normalized,
    }
}

/// The template text of `input`.
pub fn template(input: &str) -> String {
    analyze(input).text
}

/// Temperature bucket, part of the cache key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TemperatureBucket {
    /// Exactly 0.
    Zero,
    /// Up to 0.3.
    Low,
    /// Up to 0.7.
    Mid,
    /// Above 0.7: bypasses the cache by default.
    Hot,
}

impl TemperatureBucket {
    /// Bucket of a temperature.
    pub fn of(t: f64) -> Self {
        if t <= 0.0 {
            TemperatureBucket::Zero
        } else if t <= 0.3 {
            TemperatureBucket::Low
        } else if t <= 0.7 {
            TemperatureBucket::Mid
        } else {
            TemperatureBucket::Hot
        }
    }

    /// Stable label.
    pub fn label(self) -> &'static str {
        match self {
            TemperatureBucket::Zero => "0",
            TemperatureBucket::Low => "<=0.3",
            TemperatureBucket::Mid => "<=0.7",
            TemperatureBucket::Hot => ">0.7",
        }
    }
}

/// SHA-256 of a string as lowercase hex.
pub fn sha256_hex(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

/// Everything except the template text that must match for two prompts to share an answer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Scope {
    /// Tenant, or `*` for the shared commons.
    pub tenant: String,
    /// Model name as requested.
    pub model: String,
    /// SHA-256 of the system prompt (empty string when there is none).
    pub system_prompt_sha256: String,
    /// SHA-256 of the earlier conversation turns, so different histories never mix.
    pub context_sha256: String,
    /// Temperature bucket.
    pub temperature: TemperatureBucket,
    /// Embedder identity, so vectors from different embedders are never compared.
    pub embedder: String,
}

impl Scope {
    /// Namespace id used to filter the index.
    pub fn namespace(&self) -> u64 {
        let material = format!(
            "{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
            self.tenant,
            self.model,
            self.system_prompt_sha256,
            self.context_sha256,
            self.temperature.label(),
            self.embedder
        );
        xxh3_64(material.as_bytes())
    }

    /// The same scope in the shared commons (tenant replaced by `*`).
    pub fn shared(&self) -> Scope {
        Scope {
            tenant: "*".to_string(),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn renders_placeholders() {
        assert_eq!(
            template("What is the refund policy for France?"),
            "what is the refund policy for {COUNTRY}"
        );
        assert_eq!(
            template("What is the refund policy for Spain?"),
            template("What is the refund policy for France ?")
        );
        assert_eq!(
            template("Ship 1,000 units to SKU-12 by 2024-03-12!"),
            "ship {NUMBER} units to {IDENT} by {DATE}"
        );
    }

    #[test]
    fn temperature_buckets() {
        assert_eq!(TemperatureBucket::of(0.0), TemperatureBucket::Zero);
        assert_eq!(TemperatureBucket::of(0.3), TemperatureBucket::Low);
        assert_eq!(TemperatureBucket::of(0.31), TemperatureBucket::Mid);
        assert_eq!(TemperatureBucket::of(0.7), TemperatureBucket::Mid);
        assert_eq!(TemperatureBucket::of(0.71), TemperatureBucket::Hot);
    }

    #[test]
    fn namespaces_separate_scopes() {
        let a = Scope {
            tenant: "a".into(),
            model: "m".into(),
            system_prompt_sha256: sha256_hex(""),
            context_sha256: sha256_hex(""),
            temperature: TemperatureBucket::Zero,
            embedder: "hash".into(),
        };
        let b = Scope {
            tenant: "b".into(),
            ..a.clone()
        };
        assert_ne!(a.namespace(), b.namespace());
        assert_eq!(a.shared().namespace(), b.shared().namespace());
        let hot = Scope {
            temperature: TemperatureBucket::Hot,
            ..a.clone()
        };
        assert_ne!(a.namespace(), hot.namespace());
    }

    const FRAGMENTS: &[&str] = &[
        "what",
        "is",
        "the",
        "refund",
        "policy",
        "for",
        "France",
        "Spain",
        "french",
        "1,000",
        "1 000",
        "1,5",
        "12%",
        "€12",
        "12 EUR",
        "$3.50",
        "2024-03-12",
        "12/03/2024",
        "25/12/2024",
        "12 March 2024",
        "mars",
        "today",
        "demain",
        "aujourd'hui",
        "not",
        "never",
        "don't",
        "sans",
        "SKU-1234",
        "v1.2.3",
        "get_user",
        "getUser",
        "HttpClient",
        "src/main.rs",
        "jane@example.org",
        "https://example.com/a",
        "+33 6 12 34 56 78",
        "?",
        "!",
        ".",
        ",",
        "three",
        "3rd",
        "États-Unis",
        "Côte d'Ivoire",
        "US",
        "us",
        "{COUNTRY}",
        "x",
        "1",
        "0",
        "-",
        "/",
        "'",
        "ﬁ",
        "１２",
        "İ",
    ];

    fn sentence() -> impl Strategy<Value = String> {
        let frag = prop::sample::select(FRAGMENTS);
        let sep = prop::sample::select(&[" ", "  ", "\t", "\n", ", ", " - ", ""][..]);
        prop::collection::vec((frag, sep), 0..14).prop_map(|parts| {
            parts
                .into_iter()
                .map(|(f, s)| format!("{f}{s}"))
                .collect::<String>()
        })
    }

    fn reshape_whitespace(s: &str, seed: u64) -> String {
        let ws = [" ", "  ", "\t", "\n", " \u{3000}", "\r\n"];
        let mut out = String::from(ws[(seed % 6) as usize]);
        for (i, w) in s.split_whitespace().enumerate() {
            if i > 0 {
                out.push_str(ws[((seed >> (i % 16)) % 6) as usize]);
            }
            out.push_str(w);
        }
        out.push_str(ws[((seed >> 3) % 6) as usize]);
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

        #[test]
        fn template_is_idempotent(s in sentence()) {
            let once = template(&s);
            prop_assert_eq!(template(&once), once.clone(), "input {:?}", s);
        }

        #[test]
        fn template_is_idempotent_on_arbitrary_text(s in "\\PC{0,40}") {
            let once = template(&s);
            prop_assert_eq!(template(&once), once.clone(), "input {:?}", s);
        }

        #[test]
        fn whitespace_never_changes_the_key(s in sentence(), seed in any::<u64>()) {
            let a = analyze(&s);
            let b = analyze(&reshape_whitespace(&s, seed));
            prop_assert_eq!(a.text, b.text);
            prop_assert_eq!(a.slots.key(), b.slots.key());
        }
    }
}
