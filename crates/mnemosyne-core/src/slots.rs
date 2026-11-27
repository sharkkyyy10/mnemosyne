//! Deterministic, rule-based slot extraction.
//!
//! A slot is an exact fact in a prompt: a number, an amount of money, a date, a country, a
//! negation, an identifier, or a personal-data value. Two prompts can only share a cached
//! answer when their slots are identical, so "refund policy for France" and "refund policy
//! for Spain" can never hit each other, however similar the rest of the wording.
//!
//! Detectors run in priority order on the normalised text and never overlap:
//! personal data and URLs → dates → identifiers → money → numbers → countries → negations.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::countries;
use crate::normalize::{fold_accents, normalize, word_spans, Normalized};
use crate::pii::{self, PiiKind, Raw};

/// Kind of slot. The order of the variants is the canonical sort order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SlotKind {
    /// A plain number or percentage.
    Number,
    /// A currency amount.
    Money,
    /// A calendar or relative date.
    Date,
    /// A country (ISO 3166 code).
    Country,
    /// A negation word.
    Negation,
    /// An identifier: code name, path, SKU or version.
    Ident,
    /// E-mail address (hashed).
    Email,
    /// URL (hashed).
    Url,
    /// Phone number (hashed).
    Phone,
    /// IBAN (hashed).
    Iban,
    /// Card number (hashed).
    Card,
    /// French social-security number (hashed).
    Ssn,
}

impl SlotKind {
    /// Upper-case name used in templates, as in `{COUNTRY}`.
    pub fn name(self) -> &'static str {
        match self {
            SlotKind::Number => "NUMBER",
            SlotKind::Money => "MONEY",
            SlotKind::Date => "DATE",
            SlotKind::Country => "COUNTRY",
            SlotKind::Negation => "NEGATION",
            SlotKind::Ident => "IDENT",
            SlotKind::Email => "EMAIL",
            SlotKind::Url => "URL",
            SlotKind::Phone => "PHONE",
            SlotKind::Iban => "IBAN",
            SlotKind::Card => "CARD",
            SlotKind::Ssn => "SSN",
        }
    }

    /// True for kinds whose canonical form is a hash (the raw value is never kept).
    pub fn is_hashed(self) -> bool {
        matches!(
            self,
            SlotKind::Email
                | SlotKind::Url
                | SlotKind::Phone
                | SlotKind::Iban
                | SlotKind::Card
                | SlotKind::Ssn
        )
    }
}

impl fmt::Display for SlotKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One extracted slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    /// Slot kind.
    pub kind: SlotKind,
    /// Canonical value, for example `FR`, `EUR:12`, `2024-03-12` or `1000`.
    pub canonical: String,
    /// Byte span in the normalised text.
    pub span: (usize, usize),
}

/// All slots of a prompt, sorted by `(kind, canonical)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    /// The slots.
    pub items: Vec<Slot>,
}

/// The comparable part of a slot set: `(kind, canonical)` pairs in canonical order.
pub type SlotKey = Vec<(SlotKind, String)>;

impl Slots {
    /// The comparable key; two prompts can hit each other only when these are equal.
    pub fn key(&self) -> SlotKey {
        self.items
            .iter()
            .map(|s| (s.kind, s.canonical.clone()))
            .collect()
    }

    /// Canonical values of one kind.
    pub fn values(&self, kind: SlotKind) -> Vec<&str> {
        self.items
            .iter()
            .filter(|s| s.kind == kind)
            .map(|s| s.canonical.as_str())
            .collect()
    }
}

/// Explain the first difference between two slot keys, or `None` when they are equal.
///
/// `query` is the new prompt and `cached` the stored candidate, so the message reads
/// "COUNTRY differs: ES ≠ FR" for a Spanish question against a cached French one.
pub fn describe_difference(query: &SlotKey, cached: &SlotKey) -> Option<String> {
    if query == cached {
        return None;
    }
    let mut kinds: Vec<SlotKind> = query.iter().chain(cached.iter()).map(|(k, _)| *k).collect();
    kinds.sort();
    kinds.dedup();
    for kind in kinds {
        let q: Vec<&str> = query
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, v)| v.as_str())
            .collect();
        let c: Vec<&str> = cached
            .iter()
            .filter(|(k, _)| *k == kind)
            .map(|(_, v)| v.as_str())
            .collect();
        if q != c {
            let show = |v: &[&str]| -> String {
                if v.is_empty() {
                    "none".to_string()
                } else if kind.is_hashed() {
                    format!("{} value(s)", v.len())
                } else if kind == SlotKind::Negation {
                    v.len().to_string()
                } else {
                    v.join(", ")
                }
            };
            if kind.is_hashed() && q.len() == c.len() {
                return Some(format!("{kind} differs"));
            }
            return Some(format!("{kind} differs: {} ≠ {}", show(&q), show(&c)));
        }
    }
    None
}

/// Hash a raw personal value for a slot. The raw value is never stored.
fn hashed(kind: SlotKind, raw: &str) -> String {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    let mut h = Sha256::new();
    h.update(kind.name().as_bytes());
    h.update([0]);
    h.update(compact.to_lowercase().as_bytes());
    let d = h.finalize();
    let mut s = String::from("h:");
    for b in d.iter().take(8) {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

struct Rx {
    iso_date: Regex,
    num_date: Regex,
    day_month: Regex,
    month_day: Regex,
    month_year: Regex,
    month_bare: Regex,
    relative: Regex,
    path: Regex,
    version: Regex,
    dotted: Regex,
    sku: Regex,
    snake: Regex,
    camel: Regex,
    pascal: Regex,
    money_prefix: Regex,
    money_suffix: Regex,
    number: Regex,
    neg_contraction: Regex,
}

const NUM: &str = r"(?:\d{1,3}(?:[ ,]\d{3})+(?:\.\d+)?|\d+(?:[.,]\d+)?)";
const MONTHS: &str = "january|february|march|april|may|june|july|august|september|october|november|december|janvier|février|fevrier|mars|avril|mai|juin|juillet|août|aout|septembre|octobre|novembre|décembre|decembre|jan|feb|mar|apr|jun|jul|aug|sept|sep|oct|nov|dec|janv|févr|fevr|avr|juil|déc";
const BARE_MONTHS: &str = "january|february|march|april|june|july|august|september|october|november|december|janvier|février|fevrier|avril|juillet|août|septembre|octobre|novembre|décembre|decembre";
const CURRENCY_SYMBOLS: &str = r"€|\$|£|¥|₹|₩|₽|₺|₣";
const CURRENCY_CODES: &str =
    "eur|usd|gbp|jpy|chf|cad|aud|inr|cny|sek|nok|dkk|pln|brl|mxn|nzd|sgd|hkd|krw|zar|try";
const CURRENCY_WORDS: &str = "euros?|dollars?|yens?|rupees?|francs?|livres? sterling";

#[allow(clippy::expect_used)] // static patterns, covered by the unit tests
fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let re = |s: &str| Regex::new(s).expect("valid built-in regex");
        Rx {
            iso_date: re(r"\b(\d{4})-(\d{1,2})-(\d{1,2})\b"),
            num_date: re(r"\b(\d{1,2})[/.](\d{1,2})[/.](\d{4})\b"),
            day_month: re(&format!(
                r"\b(\d{{1,2}})(?:st|nd|rd|th|er)? (?:of )?({MONTHS})\b\.?(?:,? (\d{{4}})\b)?"
            )),
            month_day: re(&format!(
                r"\b({MONTHS})\.? (\d{{1,2}})(?:st|nd|rd|th)?\b(?:,? (\d{{4}})\b)?"
            )),
            month_year: re(&format!(r"\b({MONTHS})\.? (\d{{4}})\b")),
            month_bare: re(&format!(r"\b({BARE_MONTHS})\b")),
            relative: re(r"\b(today|tomorrow|yesterday|tonight|aujourd'hui|demain|hier|après-demain|apres-demain|avant-hier)\b"),
            path: re(r"(?:\.{1,2}/|/|~/)?[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)+/?"),
            version: re(r"\b[vV]\d+(?:\.\d+){1,3}\b"),
            dotted: re(r"\b\d+\.\d+\.\d+(?:\.\d+)?\b"),
            sku: re(r"\b[A-Za-z][A-Za-z0-9]*(?:-[A-Za-z0-9]+)*-\d[A-Za-z0-9-]*\b"),
            snake: re(r"\b[A-Za-z0-9]+(?:_[A-Za-z0-9]+)+\b"),
            camel: re(r"\b[a-z][a-z0-9]*(?:[A-Z][a-z0-9]+)+\b"),
            pascal: re(r"\b[A-Z][a-z0-9]+(?:[A-Z][a-z0-9]+)+\b"),
            money_prefix: re(&format!(
                r"(?:({CURRENCY_SYMBOLS})|\b({CURRENCY_CODES})) ?({NUM})"
            )),
            money_suffix: re(&format!(
                r"({NUM}) ?(?:({CURRENCY_SYMBOLS})|({CURRENCY_CODES}|{CURRENCY_WORDS})\b)"
            )),
            number: re(&format!(r"{NUM}%?")),
            neg_contraction: re(r"\b[a-z]+n't\b"),
        }
    })
}

const NUMBER_WORDS: &[(&str, &str)] = &[
    ("zero", "0"),
    ("two", "2"),
    ("three", "3"),
    ("four", "4"),
    ("five", "5"),
    ("six", "6"),
    ("seven", "7"),
    ("eight", "8"),
    ("nine", "9"),
    ("ten", "10"),
    ("eleven", "11"),
    ("twelve", "12"),
    ("thirteen", "13"),
    ("fourteen", "14"),
    ("fifteen", "15"),
    ("sixteen", "16"),
    ("seventeen", "17"),
    ("eighteen", "18"),
    ("nineteen", "19"),
    ("twenty", "20"),
    ("thirty", "30"),
    ("forty", "40"),
    ("fifty", "50"),
    ("sixty", "60"),
    ("seventy", "70"),
    ("eighty", "80"),
    ("ninety", "90"),
    ("hundred", "100"),
    ("thousand", "1000"),
    ("million", "1000000"),
    ("billion", "1000000000"),
    ("dozen", "12"),
    ("zéro", "0"),
    ("deux", "2"),
    ("trois", "3"),
    ("quatre", "4"),
    ("cinq", "5"),
    ("sept", "7"),
    ("huit", "8"),
    ("neuf", "9"),
    ("dix", "10"),
    ("onze", "11"),
    ("douze", "12"),
    ("treize", "13"),
    ("quatorze", "14"),
    ("quinze", "15"),
    ("seize", "16"),
    ("vingt", "20"),
    ("trente", "30"),
    ("quarante", "40"),
    ("cinquante", "50"),
    ("soixante", "60"),
    ("cent", "100"),
    ("mille", "1000"),
];

const NEGATIONS: &[&str] = &[
    "not", "no", "never", "without", "except", "cannot", "none", "nothing", "nor", "neither",
    "pas", "jamais", "sans", "sauf", "aucun", "aucune", "rien", "ni",
];

fn month_number(name: &str) -> Option<u32> {
    let n = fold_accents(name);
    let n = n.trim_end_matches('.');
    let m = match n {
        "january" | "janvier" | "jan" | "janv" => 1,
        "february" | "fevrier" | "feb" | "fevr" => 2,
        "march" | "mars" | "mar" => 3,
        "april" | "avril" | "apr" | "avr" => 4,
        "may" | "mai" => 5,
        "june" | "juin" | "jun" => 6,
        "july" | "juillet" | "jul" | "juil" => 7,
        "august" | "aout" | "aug" => 8,
        "september" | "septembre" | "sept" | "sep" => 9,
        "october" | "octobre" | "oct" => 10,
        "november" | "novembre" | "nov" => 11,
        "december" | "decembre" | "dec" => 12,
        _ => return None,
    };
    Some(m)
}

fn days_in_month(year: Option<u32>, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => match year {
            Some(y) if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
            Some(_) => 28,
            None => 29,
        },
    }
}

fn date_canonical(year: Option<u32>, month: u32, day: Option<u32>) -> Option<String> {
    if !(1..=12).contains(&month) {
        return None;
    }
    if let Some(d) = day {
        if d == 0 || d > days_in_month(year, month) {
            return None;
        }
    }
    Some(match (year, day) {
        (Some(y), Some(d)) => format!("{y:04}-{month:02}-{d:02}"),
        (Some(y), None) => format!("{y:04}-{month:02}"),
        (None, Some(d)) => format!("--{month:02}-{d:02}"),
        (None, None) => format!("--{month:02}"),
    })
}

/// Canonical form of a number such as `1,000`, `1 000`, `1.50` or `1,5`.
pub fn canonical_number(raw: &str) -> Option<String> {
    let (body, pct) = match raw.strip_suffix('%') {
        Some(b) => (b, true),
        None => (raw, false),
    };
    let body = body.trim();
    let grouped = body.len() > 4
        && body.split([' ', ',']).enumerate().all(|(i, g)| {
            if i == 0 {
                (1..=3).contains(&g.len())
            } else {
                g.len() >= 3
            }
        })
        && body.contains([' ', ',']);
    let (int_part, frac_part) = if grouped {
        let no_sep: String = body.chars().filter(|c| *c != ' ' && *c != ',').collect();
        match no_sep.split_once('.') {
            Some((i, f)) => (i.to_string(), f.to_string()),
            None => (no_sep, String::new()),
        }
    } else {
        match body.split_once(['.', ',']) {
            Some((i, f)) => (i.to_string(), f.to_string()),
            None => (body.to_string(), String::new()),
        }
    };
    if int_part.is_empty() || !int_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if !frac_part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let int_trim = int_part.trim_start_matches('0');
    let int_trim = if int_trim.is_empty() { "0" } else { int_trim };
    let frac_trim = frac_part.trim_end_matches('0');
    let mut out = int_trim.to_string();
    if !frac_trim.is_empty() {
        out.push('.');
        out.push_str(frac_trim);
    }
    if pct {
        out.push('%');
    }
    Some(out)
}

fn currency_code(symbol_or_code: &str) -> &'static str {
    match symbol_or_code {
        "€" | "eur" | "euro" | "euros" => "EUR",
        "$" | "usd" | "dollar" | "dollars" => "USD",
        "£" | "gbp" | "livre sterling" | "livres sterling" => "GBP",
        "¥" | "jpy" | "yen" | "yens" => "JPY",
        "₹" | "inr" | "rupee" | "rupees" => "INR",
        "₩" | "krw" => "KRW",
        "₽" => "RUB",
        "₺" | "try" => "TRY",
        "₣" | "chf" | "franc" | "francs" => "CHF",
        "cad" => "CAD",
        "aud" => "AUD",
        "cny" => "CNY",
        "sek" => "SEK",
        "nok" => "NOK",
        "dkk" => "DKK",
        "pln" => "PLN",
        "brl" => "BRL",
        "mxn" => "MXN",
        "nzd" => "NZD",
        "sgd" => "SGD",
        "hkd" => "HKD",
        "zar" => "ZAR",
        _ => "XXX",
    }
}

fn country_index() -> &'static HashMap<String, &'static str> {
    static IDX: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    IDX.get_or_init(|| {
        let mut map = HashMap::new();
        for line in countries::TABLE.lines() {
            let Some((code, aliases)) = line.split_once(':') else {
                continue;
            };
            let code = code.trim();
            for alias in aliases.split(',') {
                let key = alias_key(alias.trim());
                if !key.is_empty() {
                    map.insert(key, code);
                }
            }
        }
        map
    })
}

/// Lowercase, accent-folded, words joined by single spaces (`Côte d'Ivoire` → `cote d ivoire`).
fn alias_key(s: &str) -> String {
    let folded = fold_accents(&s.to_lowercase());
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Mutable state of one extraction pass: a masked view of the text (bytes claimed by an
/// earlier pass are replaced by a non-word filler), the claimed bytes and the new slots.
struct Extraction {
    text: String,
    lower: String,
    taken: Vec<bool>,
    items: Vec<Slot>,
}

const FILLER: char = '\u{1}';

impl Extraction {
    fn free(&self, start: usize, end: usize) -> bool {
        start < end && end <= self.taken.len() && !self.taken[start..end].iter().any(|&t| t)
    }

    fn is_word_at(&self, pos: usize, c: char) -> bool {
        c.is_alphanumeric() && !self.taken.get(pos).copied().unwrap_or(false)
    }

    /// True when the characters just outside `[start, end)` are not unclaimed letters or digits.
    fn bounded(&self, start: usize, end: usize) -> bool {
        let t = &self.lower;
        let before = t[..start].char_indices().next_back();
        let after = t[end..].chars().next();
        !before.is_some_and(|(i, c)| self.is_word_at(i, c))
            && !after.is_some_and(|c| self.is_word_at(end, c))
    }

    /// Like [`Self::bounded`], and also rejects a numeric neighbour such as `1.` or `.5`, so
    /// `v1.2.3` never lends its `3` to a date.
    fn clean(&self, start: usize, end: usize) -> bool {
        if !self.bounded(start, end) {
            return false;
        }
        let t = &self.lower;
        let free = |i: usize| !self.taken.get(i).copied().unwrap_or(true);
        let before = t[..start].char_indices().next_back();
        if let Some((i, c)) = before {
            if free(i) && matches!(c, '.' | ',' | '/' | '-' | '_') {
                let prev = t[..i].chars().next_back();
                if prev.is_some_and(|p| p.is_ascii_digit()) {
                    return false;
                }
            }
        }
        let mut after = t[end..].chars();
        if let (Some(c), Some(n)) = (after.next(), after.next()) {
            if free(end) && matches!(c, '.' | ',' | '/' | '-') && n.is_ascii_digit() {
                return false;
            }
        }
        true
    }

    fn push(&mut self, kind: SlotKind, canonical: String, start: usize, end: usize) -> bool {
        if !self.free(start, end) {
            return false;
        }
        self.taken[start..end].iter_mut().for_each(|t| *t = true);
        self.items.push(Slot {
            kind,
            canonical,
            span: (start, end),
        });
        true
    }
}

fn masked_view(s: &str, claimed: &[bool]) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        if claimed[i] {
            for _ in 0..c.len_utf8() {
                out.push(FILLER);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Extract the slots of `input` (normalised first).
pub fn extract(input: &str) -> (Normalized, Slots) {
    let norm = normalize(input);
    let slots = extract_normalized(&norm);
    (norm, slots)
}

/// Extract the slots of an already normalised prompt.
///
/// Extraction runs to a fixed point: after each pass the claimed spans are masked and the
/// detectors run again, so a match rejected because of a neighbour that later became a
/// slot is found. This is what makes `template(template(x)) == template(x)`.
pub fn extract_normalized(norm: &Normalized) -> Slots {
    let mut claimed = vec![false; norm.text.len()];
    let mut items: Vec<Slot> = Vec::new();
    for _ in 0..8 {
        let mut ex = Extraction {
            text: masked_view(&norm.text, &claimed),
            lower: masked_view(&norm.lower, &claimed),
            taken: claimed.clone(),
            items: Vec::new(),
        };
        personal(&mut ex);
        dates(&mut ex);
        idents(&mut ex);
        money(&mut ex);
        numbers(&mut ex);
        countries_pass(&mut ex);
        negations(&mut ex);
        if ex.items.is_empty() {
            break;
        }
        items.extend(ex.items);
        claimed = vec![false; norm.text.len()];
        for slot in &items {
            claimed[slot.span.0..slot.span.1]
                .iter_mut()
                .for_each(|c| *c = true);
        }
    }
    let words = word_spans(&masked_view(&norm.lower, &claimed));
    let total = (words.len() + items_before(usize::MAX, &claimed, &norm.lower)).max(1);
    for slot in items.iter_mut().filter(|s| s.kind == SlotKind::Negation) {
        let before = words.iter().filter(|w| w.1 <= slot.span.0).count()
            + items_before(slot.span.0, &claimed, &norm.lower);
        slot.canonical = format!("q{}", (before * 4) / total);
    }
    items.sort_by(|a, b| (a.kind, &a.canonical, a.span).cmp(&(b.kind, &b.canonical, b.span)));
    Slots { items }
}

/// Number of claimed runs (slots) that end before `pos`: each counts as one word.
fn items_before(pos: usize, claimed: &[bool], lower: &str) -> usize {
    let mut runs = 0;
    let mut inside = false;
    for (i, _) in lower.char_indices() {
        if i >= pos {
            break;
        }
        if claimed[i] && !inside {
            runs += 1;
        }
        inside = claimed[i];
    }
    runs
}

fn personal(ex: &mut Extraction) {
    for (raw, start, end) in pii::scan(&ex.text.clone()) {
        let kind = match raw {
            Raw::Url | Raw::Pii(PiiKind::UrlCredentials) => SlotKind::Url,
            Raw::Pii(PiiKind::Email) => SlotKind::Email,
            Raw::Pii(PiiKind::Phone) => SlotKind::Phone,
            Raw::Pii(PiiKind::Iban) => SlotKind::Iban,
            Raw::Pii(PiiKind::Card) => SlotKind::Card,
            Raw::Pii(PiiKind::SsnFr) => SlotKind::Ssn,
        };
        let h = hashed(kind, &ex.text[start..end]);
        ex.push(kind, h, start, end);
    }
}

fn parse_u32(s: Option<regex::Match<'_>>) -> Option<u32> {
    s.and_then(|m| m.as_str().parse().ok())
}

fn dates(ex: &mut Extraction) {
    let r = rx();
    let lower = ex.lower.clone();
    for c in r.iso_date.captures_iter(&lower) {
        let (Some(m), Some(y), Some(mo), Some(d)) = (
            c.get(0),
            parse_u32(c.get(1)),
            parse_u32(c.get(2)),
            parse_u32(c.get(3)),
        ) else {
            continue;
        };
        if let Some(canon) = date_canonical(Some(y), mo, Some(d)) {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for c in r.num_date.captures_iter(&lower) {
        let (Some(m), Some(a), Some(b), Some(y)) = (
            c.get(0),
            parse_u32(c.get(1)),
            parse_u32(c.get(2)),
            parse_u32(c.get(3)),
        ) else {
            continue;
        };
        // dd/mm/yyyy when the first part cannot be a month, mm/dd/yyyy when the second
        // cannot. Otherwise the date is ambiguous: keep the exact digits as the slot.
        let canon = if a > 12 {
            date_canonical(Some(y), b, Some(a))
        } else if b > 12 || a == b {
            date_canonical(Some(y), a, Some(b))
        } else {
            Some(format!("ambiguous:{a:02}/{b:02}/{y:04}"))
        };
        if let Some(canon) = canon {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for c in r.day_month.captures_iter(&lower) {
        let (Some(m), Some(d), Some(mo)) = (
            c.get(0),
            parse_u32(c.get(1)),
            c.get(2).and_then(|x| month_number(x.as_str())),
        ) else {
            continue;
        };
        if let Some(canon) = date_canonical(parse_u32(c.get(3)), mo, Some(d)) {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for c in r.month_day.captures_iter(&lower) {
        let (Some(m), Some(mo), Some(d)) = (
            c.get(0),
            c.get(1).and_then(|x| month_number(x.as_str())),
            parse_u32(c.get(2)),
        ) else {
            continue;
        };
        if let Some(canon) = date_canonical(parse_u32(c.get(3)), mo, Some(d)) {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for c in r.month_year.captures_iter(&lower) {
        let (Some(m), Some(mo), Some(y)) = (
            c.get(0),
            c.get(1).and_then(|x| month_number(x.as_str())),
            parse_u32(c.get(2)),
        ) else {
            continue;
        };
        if let Some(canon) = date_canonical(Some(y), mo, None) {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for m in r.month_bare.find_iter(&lower) {
        if let Some(canon) = month_number(m.as_str()).and_then(|mo| date_canonical(None, mo, None))
        {
            if ex.clean(m.start(), m.end()) {
                ex.push(SlotKind::Date, canon, m.start(), m.end());
            }
        }
    }
    for m in r.relative.find_iter(&lower) {
        let word = fold_accents(m.as_str());
        let canon = match word.as_str() {
            "today" | "aujourd'hui" => "rel:today",
            "tonight" => "rel:tonight",
            "tomorrow" | "demain" => "rel:tomorrow",
            "yesterday" | "hier" => "rel:yesterday",
            "apres-demain" => "rel:day-after-tomorrow",
            _ => "rel:day-before-yesterday",
        };
        if ex.clean(m.start(), m.end()) {
            ex.push(SlotKind::Date, canon.to_string(), m.start(), m.end());
        }
    }
}

fn idents(ex: &mut Extraction) {
    let r = rx();
    let text = ex.text.clone();
    let push_all = |ex: &mut Extraction, re: &Regex, need_letter: bool| {
        for m in re.find_iter(&text) {
            let s = m.as_str();
            if need_letter && !s.chars().any(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            if ex.bounded(m.start(), m.end()) {
                ex.push(SlotKind::Ident, s.to_string(), m.start(), m.end());
            }
        }
    };
    for m in r.path.find_iter(&text) {
        let s = m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?']);
        let m_end = m.start() + s.len();
        let segments: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
        let rooted = s.starts_with('/')
            || s.starts_with("./")
            || s.starts_with("../")
            || s.starts_with("~/");
        let has_ext = segments
            .last()
            .is_some_and(|l| l.contains('.') && !l.ends_with('.'));
        let pathlike = rooted || segments.len() >= 3 || has_ext;
        if pathlike && s.chars().any(|c| c.is_ascii_alphabetic()) && ex.bounded(m.start(), m_end) {
            ex.push(SlotKind::Ident, s.to_string(), m.start(), m_end);
        }
    }
    push_all(ex, &r.version, false);
    push_all(ex, &r.dotted, false);
    push_all(ex, &r.sku, false);
    push_all(ex, &r.snake, true);
    push_all(ex, &r.camel, false);
    push_all(ex, &r.pascal, false);
}

fn money(ex: &mut Extraction) {
    let r = rx();
    let lower = ex.lower.clone();
    for c in r.money_prefix.captures_iter(&lower) {
        let (Some(m), Some(num)) = (c.get(0), c.get(3)) else {
            continue;
        };
        let cur = c
            .get(1)
            .or_else(|| c.get(2))
            .map(|x| x.as_str())
            .unwrap_or("");
        if !ex.bounded(m.start(), m.end()) && c.get(1).is_none() {
            continue;
        }
        let after_ok = !lower[m.end()..]
            .chars()
            .next()
            .is_some_and(|c| ex.is_word_at(m.end(), c));
        if let (true, Some(n)) = (after_ok, canonical_number(num.as_str())) {
            ex.push(
                SlotKind::Money,
                format!("{}:{n}", currency_code(cur)),
                m.start(),
                m.end(),
            );
        }
    }
    for c in r.money_suffix.captures_iter(&lower) {
        let (Some(m), Some(num)) = (c.get(0), c.get(1)) else {
            continue;
        };
        let cur = c
            .get(2)
            .or_else(|| c.get(3))
            .map(|x| x.as_str())
            .unwrap_or("");
        let before_ok = !lower[..m.start()]
            .char_indices()
            .next_back()
            .is_some_and(|(i, c)| ex.is_word_at(i, c) || ((c == '.' || c == ',') && !ex.taken[i]));
        if let (true, Some(n)) = (before_ok, canonical_number(num.as_str())) {
            ex.push(
                SlotKind::Money,
                format!("{}:{n}", currency_code(cur)),
                m.start(),
                m.end(),
            );
        }
    }
}

const ORDINAL_SUFFIXES: &[&str] = &["st", "nd", "rd", "th", "er", "ème", "eme", "e"];

fn in_number_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | ',' | '%' | '_')
}

/// Byte range of the maximal number-like word around `[start, end)`, without trailing
/// sentence punctuation.
fn number_word(lower: &str, taken: &[bool], start: usize, end: usize) -> (usize, usize) {
    let mut s = start;
    while let Some(c) = lower[..s].chars().next_back() {
        if !in_number_word(c) || taken[s - c.len_utf8()] {
            break;
        }
        s -= c.len_utf8();
    }
    let mut e = end;
    while let Some(c) = lower[e..].chars().next() {
        if !in_number_word(c) || taken[e] {
            break;
        }
        e += c.len_utf8();
    }
    while e > end && lower[..e].ends_with(['.', ',']) {
        e -= 1;
    }
    (s, e)
}

/// Candidate ends for a number match: the full match, then each shorter prefix that stops
/// at a thousands-group boundary (so `1,000 2024` can yield `1,000`).
fn number_prefixes(raw: &str) -> Vec<usize> {
    let mut ends = vec![raw.len()];
    for (i, c) in raw.char_indices().rev() {
        if (c == ' ' || c == ',' || c == '.') && i > 0 {
            ends.push(i);
        }
    }
    ends
}

fn numbers(ex: &mut Extraction) {
    let r = rx();
    let lower = ex.lower.clone();
    let mut pos = 0;
    while let Some(m) = r.number.find_at(&lower, pos) {
        let start = m.start();
        pos = m.end();
        if ex.taken[start] {
            continue;
        }
        let mut accepted = None;
        for len in number_prefixes(m.as_str()) {
            let raw = &lower[start..start + len];
            let end = start + len;
            let Some(mut canon) = canonical_number(raw) else {
                continue;
            };
            let (ws, we) = number_word(&lower, &ex.taken, start, end);
            let mut slot_end = end;
            if ws != start {
                break;
            }
            if we != end {
                let suffix = &lower[end..we];
                let plain = !raw.contains(['.', ',', '%', ' ']);
                if plain && ORDINAL_SUFFIXES.contains(&suffix) {
                    canon = format!("ord:{canon}");
                    slot_end = we;
                } else {
                    continue;
                }
            }
            if ex.push(SlotKind::Number, canon, start, slot_end) {
                accepted = Some(slot_end);
                break;
            }
        }
        match accepted {
            Some(end) => pos = end,
            None => {
                // Block the whole word so a later pass over the template sees the same text.
                let first = m.as_str().find(' ').unwrap_or(m.as_str().len());
                let (ws, we) = number_word(&lower, &ex.taken, start, start + first);
                for i in ws..we {
                    if let Some(t) = ex.taken.get_mut(i) {
                        *t = true;
                    }
                }
                pos = pos.min(we.max(start + first));
            }
        }
    }
    let words: HashMap<&str, &str> = NUMBER_WORDS.iter().copied().collect();
    for (s, e) in word_spans(&lower) {
        if let Some(v) = words.get(&lower[s..e]) {
            ex.push(SlotKind::Number, (*v).to_string(), s, e);
        }
    }
}

fn countries_pass(ex: &mut Extraction) {
    let text = ex.text.clone();
    for &(abbr, code) in countries::ABBREVIATIONS {
        let mut from = 0;
        while let Some(pos) = text[from..].find(abbr) {
            let start = from + pos;
            let end = start + abbr.len();
            let before = text[..start].char_indices().next_back();
            let after = text[end..].chars().next();
            let ends_with_dot = abbr.ends_with('.');
            let word_before =
                before.is_some_and(|(i, c)| ex.is_word_at(i, c) || (c == '.' && !ex.taken[i]));
            let word_after =
                after.is_some_and(|c| ex.is_word_at(end, c) || (c == '.' && !ex.taken[end]));
            if !word_before && (ends_with_dot || !word_after) {
                ex.push(SlotKind::Country, code.to_string(), start, end);
            }
            from = end;
        }
    }
    let lower = ex.lower.clone();
    let idx = country_index();
    let spans: Vec<(usize, usize)> = word_spans(&lower)
        .into_iter()
        .flat_map(|(s, e)| split_apostrophes(&lower, s, e))
        .collect();
    let mut i = 0;
    while i < spans.len() {
        let mut matched = None;
        for len in (1..=5).rev() {
            if i + len > spans.len() {
                continue;
            }
            let window = &spans[i..i + len];
            let joined_ok = window.windows(2).all(|w| {
                let gap = &lower[w[0].1..w[1].0];
                gap.len() <= 2 && gap.chars().all(|c| matches!(c, ' ' | '-' | '\''))
            });
            if !joined_ok {
                continue;
            }
            let (start, end) = (window[0].0, window[len - 1].1);
            if let Some(code) = idx.get(&alias_key(&lower[start..end])) {
                matched = Some((len, *code, start, end));
                break;
            }
        }
        match matched {
            Some((len, code, start, end)) => {
                ex.push(SlotKind::Country, code.to_string(), start, end);
                i += len;
            }
            None => i += 1,
        }
    }
}

/// Split `d'ivoire` into `d` and `ivoire` so multi-word aliases with apostrophes match.
fn split_apostrophes(lower: &str, s: usize, e: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = s;
    for (i, c) in lower[s..e].char_indices() {
        if c == '\'' {
            out.push((start, s + i));
            start = s + i + 1;
        }
    }
    out.push((start, e));
    out
}

fn negations(ex: &mut Extraction) {
    let lower = ex.lower.clone();
    let words = word_spans(&lower);
    let total = words.len().max(1);
    let contraction = &rx().neg_contraction;
    for (i, &(s, e)) in words.iter().enumerate() {
        let w = &lower[s..e];
        let is_neg = NEGATIONS.contains(&w) || contraction.is_match(w);
        if is_neg {
            let bucket = (i * 4) / total;
            ex.push(SlotKind::Negation, format!("q{bucket}"), s, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(s: &str) -> SlotKey {
        extract(s).1.key()
    }

    fn vals(s: &str, kind: SlotKind) -> Vec<String> {
        extract(s)
            .1
            .values(kind)
            .into_iter()
            .map(String::from)
            .collect()
    }

    #[test]
    fn countries_canonicalise() {
        for q in [
            "refund policy for France",
            "politique de remboursement en France",
            "French refund policy",
            "politica de reembolso en Francia",
            "refunds for français customers",
        ] {
            assert_eq!(vals(q, SlotKind::Country), vec!["FR"], "{q}");
        }
        assert_eq!(
            vals("refund policy for Spain", SlotKind::Country),
            vec!["ES"]
        );
        assert_eq!(
            vals("shipping to the United States", SlotKind::Country),
            vec!["US"]
        );
        assert_eq!(
            vals("livraison aux États-Unis", SlotKind::Country),
            vec!["US"]
        );
        assert_eq!(
            vals("livraison aux etats-unis", SlotKind::Country),
            vec!["US"]
        );
        assert_eq!(
            vals("prices in the US and UK", SlotKind::Country),
            vec!["GB", "US"]
        );
        assert_eq!(
            vals("tell us more", SlotKind::Country),
            Vec::<String>::new()
        );
        assert_eq!(
            vals("exports from Côte d'Ivoire", SlotKind::Country),
            vec!["CI"]
        );
        assert_eq!(
            vals("visa for Papua New Guinea", SlotKind::Country),
            vec!["PG"]
        );
        assert_ne!(
            key("refund policy for France"),
            key("refund policy for Spain")
        );
    }

    #[test]
    fn numbers_canonicalise() {
        assert_eq!(vals("send 1,000 units", SlotKind::Number), vec!["1000"]);
        assert_eq!(vals("send 1 000 units", SlotKind::Number), vec!["1000"]);
        assert_eq!(vals("send 1000 units", SlotKind::Number), vec!["1000"]);
        assert_eq!(vals("a ratio of 1,5", SlotKind::Number), vec!["1.5"]);
        assert_eq!(vals("a ratio of 1.5", SlotKind::Number), vec!["1.5"]);
        assert_eq!(vals("a ratio of 1.50", SlotKind::Number), vec!["1.5"]);
        assert_eq!(vals("growth of 12%", SlotKind::Number), vec!["12%"]);
        assert_eq!(vals("the top three cities", SlotKind::Number), vec!["3"]);
        assert_eq!(vals("the 3rd floor", SlotKind::Number), vec!["ord:3"]);
        assert_eq!(key("send 1,000 units"), key("send 1000 units"));
        assert_eq!(key("ratio 1,5"), key("ratio 1.5"));
        assert_ne!(key("ratio 1,5"), key("ratio 15"));
        assert_eq!(vals("covid19 data", SlotKind::Number), Vec::<String>::new());
    }

    #[test]
    fn money_canonicalises() {
        assert_eq!(vals("it costs €12", SlotKind::Money), vec!["EUR:12"]);
        assert_eq!(vals("it costs 12 EUR", SlotKind::Money), vec!["EUR:12"]);
        assert_eq!(vals("it costs 12 euros", SlotKind::Money), vec!["EUR:12"]);
        assert_eq!(vals("it costs $3.50", SlotKind::Money), vec!["USD:3.5"]);
        assert_eq!(vals("it costs 1 000 €", SlotKind::Money), vec!["EUR:1000"]);
        assert_eq!(key("€12 fee"), key("12 EUR fee"));
        assert_ne!(key("€12 fee"), key("$12 fee"));
    }

    #[test]
    fn dates_parse() {
        assert_eq!(vals("on 2024-03-12", SlotKind::Date), vec!["2024-03-12"]);
        assert_eq!(vals("on 25/12/2024", SlotKind::Date), vec!["2024-12-25"]);
        assert_eq!(vals("on 12/25/2024", SlotKind::Date), vec!["2024-12-25"]);
        assert_eq!(
            vals("on 03/04/2024", SlotKind::Date),
            vec!["ambiguous:03/04/2024"]
        );
        assert_eq!(vals("on 12 March 2024", SlotKind::Date), vec!["2024-03-12"]);
        assert_eq!(
            vals("on March 12, 2024", SlotKind::Date),
            vec!["2024-03-12"]
        );
        assert_eq!(vals("le 12 mars 2024", SlotKind::Date), vec!["2024-03-12"]);
        assert_eq!(vals("le 1er janvier", SlotKind::Date), vec!["--01-01"]);
        assert_eq!(vals("le 15 août 2025", SlotKind::Date), vec!["2025-08-15"]);
        assert_eq!(vals("en décembre", SlotKind::Date), vec!["--12"]);
        assert_eq!(vals("in février 2026", SlotKind::Date), vec!["2026-02"]);
        assert_eq!(vals("open today?", SlotKind::Date), vec!["rel:today"]);
        assert_eq!(
            vals("ouvert aujourd'hui ?", SlotKind::Date),
            vec!["rel:today"]
        );
        assert_eq!(
            vals("ouvert demain ?", SlotKind::Date),
            vec!["rel:tomorrow"]
        );
        assert_eq!(vals("may I ask", SlotKind::Date), Vec::<String>::new());
        assert_eq!(vals("on 31/02/2024", SlotKind::Date), Vec::<String>::new());
        assert_eq!(key("le 12 mars 2024"), key("on 2024-03-12"));
    }

    #[test]
    fn negation_changes_the_key() {
        assert_ne!(
            key("can I cancel with a fee"),
            key("can I cancel without a fee")
        );
        assert_ne!(key("is it free"), key("is it not free"));
        assert_ne!(key("is it free"), key("isn't it free"));
        assert_ne!(key("c'est gratuit"), key("ce n'est pas gratuit"));
        assert_eq!(vals("is it not free", SlotKind::Negation).len(), 1);
    }

    #[test]
    fn identifiers_are_exact() {
        assert_ne!(key("status of SKU-1234"), key("status of SKU-1235"));
        assert_eq!(
            vals("status of SKU-1234", SlotKind::Ident),
            vec!["SKU-1234"]
        );
        assert_eq!(
            vals("call get_user_by_id", SlotKind::Ident),
            vec!["get_user_by_id"]
        );
        assert_eq!(
            vals("call getUserById", SlotKind::Ident),
            vec!["getUserById"]
        );
        assert_eq!(
            vals("the HttpClient class", SlotKind::Ident),
            vec!["HttpClient"]
        );
        assert_eq!(
            vals("open src/main.rs", SlotKind::Ident),
            vec!["src/main.rs"]
        );
        assert_eq!(vals("upgrade to v1.2.3", SlotKind::Ident), vec!["v1.2.3"]);
        assert_eq!(vals("Hello there", SlotKind::Ident), Vec::<String>::new());
        assert_ne!(key("upgrade to v1.2.3"), key("upgrade to v1.2.4"));
    }

    #[test]
    fn personal_values_are_hashed() {
        let s = extract("write to jane@example.org").1;
        let e = s.values(SlotKind::Email);
        assert_eq!(e.len(), 1);
        assert!(e[0].starts_with("h:") && !e[0].contains("jane"));
        assert_ne!(
            key("write to jane@example.org"),
            key("write to john@example.org")
        );
        assert_eq!(
            key("write to jane@example.org"),
            key("write to JANE@example.org")
        );
    }

    #[test]
    fn slots_are_sorted_and_spans_valid() {
        let (n, s) = extract("Ship 3 boxes to Spain and France on 2024-03-12 for €40");
        let k = s.key();
        let mut sorted = k.clone();
        sorted.sort();
        assert_eq!(k, sorted);
        for slot in &s.items {
            assert!(slot.span.0 < slot.span.1 && slot.span.1 <= n.text.len());
        }
        assert_eq!(s.values(SlotKind::Country), vec!["ES", "FR"]);
    }

    #[test]
    fn difference_is_explained() {
        let q = key("What is the refund policy for Spain?");
        let c = key("What is the refund policy for France?");
        assert_eq!(
            describe_difference(&q, &c).as_deref(),
            Some("COUNTRY differs: ES ≠ FR")
        );
        assert_eq!(describe_difference(&c, &c), None);
        let a = key("mail jane@example.org");
        let b = key("mail john@example.org");
        assert_eq!(
            describe_difference(&a, &b).as_deref(),
            Some("EMAIL differs")
        );
    }
}
