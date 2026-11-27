//! Text normalisation shared by slot extraction, templates and the embedder.
//!
//! The normalised form is NFKC, with typographic apostrophes folded to `'` and every
//! whitespace run collapsed to one space. [`Normalized::lower`] has exactly the same byte
//! layout as [`Normalized::text`], so a span found in one is valid in the other.

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// A normalised prompt: the case-preserving text and a byte-aligned lowercase copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Normalized {
    /// NFKC text with collapsed whitespace, original case.
    pub text: String,
    /// Lowercase copy with the same byte layout as `text`.
    pub lower: String,
}

/// Normalise `input`: NFKC, fold apostrophes, collapse whitespace, then lowercase byte-aligned.
pub fn normalize(input: &str) -> Normalized {
    let nfkc: String = input
        .nfkc()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{02bc}' | '\u{2032}' => '\'',
            c => c,
        })
        .collect();
    let mut text = String::with_capacity(nfkc.len());
    for word in nfkc.split_whitespace() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(word);
    }
    let lower = lower_aligned(&text);
    Normalized { text, lower }
}

/// Lowercase each character, keeping the original when its lowercase form has a different
/// UTF-8 length or expands to several characters. This keeps byte offsets aligned.
pub fn lower_aligned(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let mut it = c.to_lowercase();
        match (it.next(), it.next()) {
            (Some(l), None) if l.len_utf8() == c.len_utf8() => out.push(l),
            _ => out.push(c),
        }
    }
    out
}

/// Strip diacritics (`é` → `e`) for dictionary matching. Not byte-aligned.
pub fn fold_accents(text: &str) -> String {
    text.nfd().filter(|c| !is_combining_mark(*c)).collect()
}

/// Word tokens of a lowercase string: maximal runs of letters, digits and inner apostrophes.
pub fn word_spans(lower: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    let chars: Vec<(usize, char)> = lower.char_indices().collect();
    for (i, &(pos, c)) in chars.iter().enumerate() {
        let inner_apostrophe = c == '\''
            && start.is_some()
            && chars.get(i + 1).is_some_and(|(_, n)| n.is_alphanumeric());
        if c.is_alphanumeric() || inner_apostrophe {
            if start.is_none() {
                start = Some(pos);
            }
        } else if let Some(s) = start.take() {
            spans.push((s, pos));
        }
    }
    if let Some(s) = start {
        spans.push((s, lower.len()));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_whitespace_and_keeps_alignment() {
        let n = normalize("  Hello\t\nWORLD  ’s  ");
        assert_eq!(n.text, "Hello WORLD 's");
        assert_eq!(n.lower, "hello world 's");
        assert_eq!(n.text.len(), n.lower.len());
    }

    #[test]
    fn nfkc_folds_compatibility_forms() {
        assert_eq!(normalize("ﬁle １２").text, "file 12");
    }

    #[test]
    fn alignment_survives_length_changing_lowercase() {
        let n = normalize("İSTANBUL ẞ");
        assert_eq!(n.text.len(), n.lower.len());
    }

    #[test]
    fn folds_accents() {
        assert_eq!(fold_accents("états-unis côte"), "etats-unis cote");
    }

    #[test]
    fn word_spans_keep_inner_apostrophes() {
        let s = "aujourd'hui, don't 'x";
        let words: Vec<&str> = word_spans(s).iter().map(|&(a, b)| &s[a..b]).collect();
        assert_eq!(words, vec!["aujourd'hui", "don't", "x"]);
    }
}
