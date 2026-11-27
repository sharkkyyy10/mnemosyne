//! Personal-data detection and reversible masking.
//!
//! Detectors: e-mail addresses, URLs with embedded credentials, phone numbers (E.164 and
//! common French and English formats), IBANs (mod-97 check), card numbers (Luhn check,
//! 13–19 digits) and French social-security numbers (NIR, with the key check).
//!
//! [`mask`] replaces every finding with a placeholder such as `[EMAIL_1]`. The mapping back
//! to the original values lives only in memory, inside [`Masked`]; its `Debug` output
//! shows counts, never values, so it is safe to log.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// What to do with personal data found in a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PiiMode {
    /// Replace each finding with a placeholder before forwarding (default).
    #[default]
    Mask,
    /// Reject the request.
    Block,
    /// Do not look for personal data.
    Off,
}

/// Kind of personal data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PiiKind {
    /// E-mail address.
    Email,
    /// URL with a `user:password@` part.
    UrlCredentials,
    /// Phone number.
    Phone,
    /// International bank account number.
    Iban,
    /// Payment card number.
    Card,
    /// French social-security number (NIR).
    SsnFr,
}

impl PiiKind {
    /// Placeholder label, as in `[EMAIL_1]`.
    pub fn label(self) -> &'static str {
        match self {
            PiiKind::Email => "EMAIL",
            PiiKind::UrlCredentials => "URL",
            PiiKind::Phone => "PHONE",
            PiiKind::Iban => "IBAN",
            PiiKind::Card => "CARD",
            PiiKind::SsnFr => "SSN",
        }
    }
}

/// One detected span of personal data (byte offsets into the scanned text).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Kind of data.
    pub kind: PiiKind,
    /// Start byte offset.
    pub start: usize,
    /// End byte offset (exclusive).
    pub end: usize,
}

struct Patterns {
    email: Regex,
    url: Regex,
    url_creds: Regex,
    iban: Regex,
    card: Regex,
    nir: Regex,
    phone: Vec<Regex>,
}

#[allow(clippy::expect_used)] // static patterns, covered by the unit tests
fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| {
        let re = |s: &str| Regex::new(s).expect("valid built-in regex");
        Patterns {
            email: re(r"(?i)\b[a-z0-9][a-z0-9._%+-]*@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}\b"),
            url: re(r#"(?i)\b(?:https?|ftp|wss?)://[^\s<>"'`]+"#),
            url_creds: re(r"(?i)^[a-z][a-z0-9+.-]*://[^\s/@:]+:[^\s/@]+@"),
            iban: re(r"(?i)\b[a-z]{2}\d{2}(?: ?[a-z0-9]){11,30}\b"),
            card: re(r"\b\d(?:[ -]?\d){12,18}\b"),
            nir: re(r"(?i)\b[12] ?\d{2} ?(?:0[1-9]|1[0-2]|[2-9]\d) ?(?:\d{2}|2[ab]) ?\d{3} ?\d{3} ?\d{2}\b"),
            phone: vec![
                re(r"\+[1-9]\d{0,2}(?:[ .-]?\(?\d\)?){6,13}\b"),
                re(r"\b0[1-9](?:[ .-]?\d{2}){4}\b"),
                re(r"(?:\(\d{3}\) ?|\b\d{3}[ .-])\d{3}[ .-]\d{4}\b"),
                re(r"\b0\d{2,4} \d{3,4} \d{3,4}\b"),
            ],
        }
    })
}

fn digits(s: &str) -> Vec<u32> {
    s.chars().filter_map(|c| c.to_digit(10)).collect()
}

/// Luhn checksum over the digits of `s` (separators ignored).
pub fn luhn_valid(s: &str) -> bool {
    let d = digits(s);
    if d.len() < 13 || d.len() > 19 {
        return false;
    }
    let sum: u32 = d
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &x)| {
            if i % 2 == 1 {
                let y = x * 2;
                if y > 9 {
                    y - 9
                } else {
                    y
                }
            } else {
                x
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

/// IBAN mod-97 check (ISO 13616). Spaces are ignored.
pub fn iban_valid(s: &str) -> bool {
    let compact: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 15 || compact.len() > 34 {
        return false;
    }
    if !compact[..2].iter().all(|c| c.is_ascii_alphabetic())
        || !compact[2..4].iter().all(|c| c.is_ascii_digit())
    {
        return false;
    }
    let rearranged = compact[4..].iter().chain(compact[..4].iter());
    let mut rem: u64 = 0;
    for c in rearranged {
        let v = match c.to_digit(36) {
            Some(v) => u64::from(v),
            None => return false,
        };
        rem = if v >= 10 {
            (rem * 100 + v) % 97
        } else {
            (rem * 10 + v) % 97
        };
    }
    rem == 1
}

/// French NIR key check: key = 97 − (first 13 digits mod 97), with Corsica 2A → 19, 2B → 18.
pub fn nir_valid(s: &str) -> bool {
    let compact: String = s
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();
    if compact.len() != 15 {
        return false;
    }
    let (body, key) = compact.split_at(13);
    let body = body.replace("2A", "19").replace("2B", "18");
    let (Ok(n), Ok(k)) = (body.parse::<u64>(), key.parse::<u64>()) else {
        return false;
    };
    97 - (n % 97) == k
}

fn claim(taken: &mut [bool], start: usize, end: usize) -> bool {
    if taken[start..end].iter().any(|&t| t) {
        return false;
    }
    taken[start..end].iter_mut().for_each(|t| *t = true);
    true
}

/// A raw span found by [`scan`], including plain URLs (used as slots, not as personal data).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Raw {
    Pii(PiiKind),
    Url,
}

/// Scan for every personal-data pattern and plain URL, without overlaps, in priority order.
pub(crate) fn scan(text: &str) -> Vec<(Raw, usize, usize)> {
    let p = patterns();
    let mut taken = vec![false; text.len()];
    let mut out = Vec::new();
    for m in p.url.find_iter(text) {
        let trimmed = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']']);
        let end = m.start() + trimmed.len();
        if claim(&mut taken, m.start(), end) {
            let kind = if p.url_creds.is_match(trimmed) {
                Raw::Pii(PiiKind::UrlCredentials)
            } else {
                Raw::Url
            };
            out.push((kind, m.start(), end));
        }
    }
    for m in p.email.find_iter(text) {
        if claim(&mut taken, m.start(), m.end()) {
            out.push((Raw::Pii(PiiKind::Email), m.start(), m.end()));
        }
    }
    for m in p.iban.find_iter(text) {
        if iban_valid(m.as_str()) && claim(&mut taken, m.start(), m.end()) {
            out.push((Raw::Pii(PiiKind::Iban), m.start(), m.end()));
        }
    }
    for m in p.nir.find_iter(text) {
        if nir_valid(m.as_str()) && claim(&mut taken, m.start(), m.end()) {
            out.push((Raw::Pii(PiiKind::SsnFr), m.start(), m.end()));
        }
    }
    for m in p.card.find_iter(text) {
        if luhn_valid(m.as_str()) && claim(&mut taken, m.start(), m.end()) {
            out.push((Raw::Pii(PiiKind::Card), m.start(), m.end()));
        }
    }
    for re in &p.phone {
        for m in re.find_iter(text) {
            if digits(m.as_str()).len() >= 8 && claim(&mut taken, m.start(), m.end()) {
                out.push((Raw::Pii(PiiKind::Phone), m.start(), m.end()));
            }
        }
    }
    out.sort_by_key(|&(_, s, _)| s);
    out
}

/// Detect personal data in `text`. Findings are sorted by position and never overlap.
pub fn detect(text: &str) -> Vec<Finding> {
    scan(text)
        .into_iter()
        .filter_map(|(raw, start, end)| match raw {
            Raw::Pii(kind) => Some(Finding { kind, start, end }),
            Raw::Url => None,
        })
        .collect()
}

/// The result of [`mask`]: the masked text and an in-memory mapping to undo it.
#[derive(Clone, Default)]
pub struct Masked {
    /// Text with every finding replaced by a placeholder.
    pub text: String,
    /// What was found (positions refer to the input text).
    pub findings: Vec<Finding>,
    mapping: Vec<(String, String)>,
}

impl fmt::Debug for Masked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Masked")
            .field("counts", &self.counts())
            .finish_non_exhaustive()
    }
}

impl Masked {
    /// Number of findings per kind. This is the only thing that should ever be logged.
    pub fn counts(&self) -> BTreeMap<&'static str, usize> {
        let mut c = BTreeMap::new();
        for f in &self.findings {
            *c.entry(f.kind.label()).or_insert(0) += 1;
        }
        c
    }

    /// True when nothing was masked.
    pub fn is_clean(&self) -> bool {
        self.findings.is_empty()
    }

    /// Restore the original values in a text produced from the masked prompt.
    pub fn unmask(&self, s: &str) -> String {
        if self.mapping.is_empty() || !s.contains('[') {
            return s.to_string();
        }
        let mut out = s.to_string();
        // Longest placeholders first so `[EMAIL_10]` is not hit by `[EMAIL_1]`.
        let mut pairs: Vec<&(String, String)> = self.mapping.iter().collect();
        pairs.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        for (placeholder, original) in pairs {
            out = out.replace(placeholder.as_str(), original);
        }
        out
    }

    /// A streaming unmasker for answers that arrive in pieces.
    pub fn stream(&self) -> StreamUnmasker<'_> {
        StreamUnmasker {
            masked: self,
            pending: String::new(),
        }
    }
}

/// Unmasks a text that arrives in chunks, holding back anything that may be the start of a
/// placeholder split across two chunks.
pub struct StreamUnmasker<'a> {
    masked: &'a Masked,
    pending: String,
}

const MAX_PLACEHOLDER: usize = 16;

impl StreamUnmasker<'_> {
    /// Feed a chunk; returns the text that is safe to emit now.
    pub fn push(&mut self, chunk: &str) -> String {
        self.pending.push_str(chunk);
        let cut = match self.pending.rfind('[') {
            Some(i)
                if !self.pending[i..].contains(']') && self.pending.len() - i < MAX_PLACEHOLDER =>
            {
                i
            }
            _ => self.pending.len(),
        };
        let ready: String = self.pending.drain(..cut).collect();
        self.masked.unmask(&ready)
    }

    /// Flush whatever is still held back.
    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.pending);
        self.masked.unmask(&rest)
    }
}

/// Replace each finding with `[KIND_n]`. The same value always gets the same placeholder.
pub fn mask(text: &str) -> Masked {
    let findings = detect(text);
    let mut out = String::with_capacity(text.len());
    let mut mapping: Vec<(String, String)> = Vec::new();
    let mut per_kind: BTreeMap<PiiKind, usize> = BTreeMap::new();
    let mut last = 0;
    for f in &findings {
        out.push_str(&text[last..f.start]);
        let original = &text[f.start..f.end];
        let placeholder = match mapping.iter().find(|(_, o)| o == original) {
            Some((p, _)) => p.clone(),
            None => {
                let n = per_kind.entry(f.kind).or_insert(0);
                *n += 1;
                let p = format!("[{}_{}]", f.kind.label(), n);
                mapping.push((p.clone(), original.to_string()));
                p
            }
        };
        out.push_str(&placeholder);
        last = f.end;
    }
    out.push_str(&text[last..]);
    Masked {
        text: out,
        findings,
        mapping,
    }
}

/// Mask several texts (the messages of one request) with one shared placeholder numbering.
pub fn mask_many(texts: &[&str]) -> (Vec<String>, Masked) {
    const SEP: char = '\u{0}';
    let joined = texts
        .iter()
        .map(|t| t.replace(SEP, " "))
        .collect::<Vec<_>>()
        .join("\u{0}");
    let m = mask(&joined);
    let parts = m.text.split(SEP).map(String::from).collect();
    (parts, m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<PiiKind> {
        detect(s).into_iter().map(|f| f.kind).collect()
    }

    #[test]
    fn luhn_accepts_valid_and_rejects_invalid() {
        assert!(luhn_valid("4111 1111 1111 1111"));
        assert!(luhn_valid("5555-5555-5555-4444"));
        assert!(luhn_valid("378282246310005"));
        assert!(!luhn_valid("4111 1111 1111 1112"));
        assert!(!luhn_valid("1234 5678 9012 3456"));
        assert!(!luhn_valid("4111"));
    }

    #[test]
    fn iban_accepts_valid_and_rejects_invalid() {
        assert!(iban_valid("FR76 3000 6000 0112 3456 7890 189"));
        assert!(iban_valid("DE89370400440532013000"));
        assert!(iban_valid("GB82 WEST 1234 5698 7654 32"));
        assert!(!iban_valid("FR76 3000 6000 0112 3456 7890 188"));
        assert!(!iban_valid("DE89370400440532013001"));
    }

    #[test]
    fn nir_key_check() {
        // 1 84 12 76 451 089 → key 46.
        assert!(nir_valid("1 84 12 76 451 089 46"));
        assert!(!nir_valid("1 84 12 76 451 089 47"));
        assert!(nir_valid("2 90 02 2A 004 123 04"));
    }

    #[test]
    fn detects_each_kind() {
        assert_eq!(
            kinds("mail me at jane.doe@example.org"),
            vec![PiiKind::Email]
        );
        assert_eq!(
            kinds("card 4111 1111 1111 1111 please"),
            vec![PiiKind::Card]
        );
        assert_eq!(
            kinds("card 4111 1111 1111 1112 please"),
            Vec::<PiiKind>::new()
        );
        assert_eq!(
            kinds("IBAN FR76 3000 6000 0112 3456 7890 189"),
            vec![PiiKind::Iban]
        );
        assert_eq!(kinds("call +33 6 12 34 56 78"), vec![PiiKind::Phone]);
        assert_eq!(kinds("appelle le 06 12 34 56 78"), vec![PiiKind::Phone]);
        assert_eq!(kinds("call (415) 555-0132"), vec![PiiKind::Phone]);
        assert_eq!(kinds("NIR 1 84 12 76 451 089 46"), vec![PiiKind::SsnFr]);
        assert_eq!(
            kinds("see https://user:hunter2@db.example.com/x"),
            vec![PiiKind::UrlCredentials]
        );
        assert_eq!(kinds("see https://example.com/docs"), Vec::<PiiKind>::new());
        assert_eq!(kinds("we sold 1000 units in 2024"), Vec::<PiiKind>::new());
    }

    #[test]
    fn masking_is_reversible_and_debug_shows_counts_only() {
        let src = "Email jane@example.org and jane@example.org, card 4111 1111 1111 1111.";
        let m = mask(src);
        assert_eq!(m.text, "Email [EMAIL_1] and [EMAIL_1], card [CARD_1].");
        assert_eq!(m.unmask(&m.text), src);
        let dbg = format!("{m:?}");
        assert!(dbg.contains("EMAIL") && dbg.contains('2'));
        assert!(
            !dbg.contains("jane"),
            "debug output must not contain values: {dbg}"
        );
        assert!(!dbg.contains("4111"));
        assert_eq!(m.counts().get("EMAIL"), Some(&2));
    }

    #[test]
    fn stream_unmask_handles_split_placeholders() {
        let m = mask("write to jane@example.org");
        let mut s = m.stream();
        let mut out = String::new();
        for chunk in ["Sure, I wrote to [EM", "AIL_", "1] today", "."] {
            out.push_str(&s.push(chunk));
        }
        out.push_str(&s.finish());
        assert_eq!(out, "Sure, I wrote to jane@example.org today.");
    }

    #[test]
    fn mask_many_shares_numbering() {
        let (parts, m) = mask_many(&[
            "from jane@example.org",
            "to bob@example.org and jane@example.org",
        ]);
        assert_eq!(parts, vec!["from [EMAIL_1]", "to [EMAIL_2] and [EMAIL_1]"]);
        assert_eq!(m.unmask("[EMAIL_2]"), "bob@example.org");
    }

    #[test]
    fn unmask_prefers_longest_placeholder() {
        let emails: Vec<String> = (0..10).map(|i| format!("u{i}@example.org")).collect();
        let m = mask(&emails.join(" "));
        assert_eq!(m.unmask("[EMAIL_10]"), "u9@example.org");
        assert_eq!(m.unmask("[EMAIL_1]"), "u0@example.org");
    }
}
