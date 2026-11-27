//! Seeded synthetic corpus: 240 intents × 6 paraphrase frames × slot values.
//!
//! An intent is a (topic, product) pair such as "refund policy" × "laptop". Its answer
//! depends on the intent and the slot values (country, and an amount or a date for some
//! topics), never on the wording. Frames come in near-duplicate pairs ("What is" / "What's")
//! so some paraphrases are lexically close, and negatives are drawn mostly from intents
//! that share a topic or a product, which is where a semantic cache goes wrong.

use crate::rng::Rng;

/// Which extra slot a topic carries besides the country.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Extra {
    /// Country only.
    None,
    /// Country and an amount of money.
    Money,
    /// Country and a date.
    Date,
}

/// Topics and their extra slot.
pub const TOPICS: [(&str, Extra); 24] = [
    ("refund policy", Extra::None),
    ("return window", Extra::None),
    ("warranty period", Extra::None),
    ("shipping cost", Extra::None),
    ("delivery time", Extra::None),
    ("customs rules", Extra::None),
    ("repair service", Extra::None),
    ("trade-in offer", Extra::None),
    ("student discount", Extra::None),
    ("recycling scheme", Extra::None),
    ("data protection terms", Extra::None),
    ("support hours", Extra::None),
    ("shipping fee", Extra::Money),
    ("payment options", Extra::Money),
    ("instalment plan", Extra::Money),
    ("import duty", Extra::Money),
    ("price match policy", Extra::Money),
    ("gift wrapping fee", Extra::Money),
    ("delivery slots", Extra::Date),
    ("store opening hours", Extra::Date),
    ("pickup availability", Extra::Date),
    ("return deadline", Extra::Date),
    ("promotion terms", Extra::Date),
    ("service appointments", Extra::Date),
];

/// Products.
pub const OBJECTS: [&str; 10] = [
    "laptop",
    "phone",
    "tablet",
    "camera",
    "printer",
    "monitor",
    "keyboard",
    "smartwatch",
    "headset",
    "router",
];

/// Paraphrase frames: `{t}` topic, `{o}` product, `{c}` country, `{x}` extra slot.
pub const FRAMES: [&str; 6] = [
    "What is the {t} for a {o} in {c}{x}?",
    "What's the {t} for a {o} in {c}{x}?",
    "Tell me the {t} of the {o} in {c}{x}",
    "Please tell me the {t} of the {o} in {c}{x}.",
    "{c}: {o} {t}{x}?",
    "{o} {t} in {c}{x}, please",
];

/// Forty countries, with the ISO code each must canonicalise to.
pub const COUNTRIES: [(&str, &str); 40] = [
    ("France", "FR"),
    ("Spain", "ES"),
    ("Germany", "DE"),
    ("Italy", "IT"),
    ("Portugal", "PT"),
    ("Belgium", "BE"),
    ("the Netherlands", "NL"),
    ("Switzerland", "CH"),
    ("Austria", "AT"),
    ("Ireland", "IE"),
    ("the United Kingdom", "GB"),
    ("Sweden", "SE"),
    ("Norway", "NO"),
    ("Denmark", "DK"),
    ("Finland", "FI"),
    ("Poland", "PL"),
    ("Greece", "GR"),
    ("Czechia", "CZ"),
    ("Hungary", "HU"),
    ("Romania", "RO"),
    ("the United States", "US"),
    ("Canada", "CA"),
    ("Mexico", "MX"),
    ("Brazil", "BR"),
    ("Argentina", "AR"),
    ("Chile", "CL"),
    ("Japan", "JP"),
    ("South Korea", "KR"),
    ("China", "CN"),
    ("India", "IN"),
    ("Singapore", "SG"),
    ("Australia", "AU"),
    ("New Zealand", "NZ"),
    ("South Africa", "ZA"),
    ("Morocco", "MA"),
    ("Egypt", "EG"),
    ("Turkey", "TR"),
    ("Israel", "IL"),
    ("Saudi Arabia", "SA"),
    ("Vietnam", "VN"),
];

/// Amounts, with their canonical money slot.
pub const AMOUNTS: [(&str, &str); 10] = [
    ("€20", "EUR:20"),
    ("€50", "EUR:50"),
    ("€100", "EUR:100"),
    ("€250", "EUR:250"),
    ("€500", "EUR:500"),
    ("$30", "USD:30"),
    ("$75", "USD:75"),
    ("$150", "USD:150"),
    ("£40", "GBP:40"),
    ("£120", "GBP:120"),
];

/// Dates, with their canonical date slot.
pub const DATES: [(&str, &str); 10] = [
    ("12 March 2026", "2026-03-12"),
    ("2026-04-01", "2026-04-01"),
    ("1 May 2026", "2026-05-01"),
    ("15/06/2026", "2026-06-15"),
    ("July 4, 2026", "2026-07-04"),
    ("2026-08-20", "2026-08-20"),
    ("3 September 2026", "2026-09-03"),
    ("10/10/2026", "2026-10-10"),
    ("25 November 2026", "2026-11-25"),
    ("2026-12-24", "2026-12-24"),
];

/// Number of intents.
pub const N_INTENTS: usize = TOPICS.len() * OBJECTS.len();

/// One synthetic prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Prompt {
    /// Intent index, `topic * 10 + object`.
    pub intent: u16,
    /// Frame index.
    pub frame: u8,
    /// Country index.
    pub country: u8,
    /// Amount or date index (0 when the topic has no extra slot).
    pub extra: u8,
}

/// Topic and product of an intent.
pub fn intent_parts(intent: u16) -> (usize, usize) {
    let i = intent as usize;
    (i / OBJECTS.len(), i % OBJECTS.len())
}

/// Extra-slot kind of an intent.
pub fn intent_extra(intent: u16) -> Extra {
    TOPICS[intent_parts(intent).0].1
}

impl Prompt {
    /// The prompt text.
    pub fn text(&self) -> String {
        let (t, o) = intent_parts(self.intent);
        let (topic, extra) = TOPICS[t];
        let x = match extra {
            Extra::None => String::new(),
            Extra::Money => format!(" for an order of {}", AMOUNTS[self.extra as usize % 10].0),
            Extra::Date => format!(" on {}", DATES[self.extra as usize % 10].0),
        };
        FRAMES[self.frame as usize % FRAMES.len()]
            .replace("{t}", topic)
            .replace("{o}", OBJECTS[o])
            .replace("{c}", COUNTRIES[self.country as usize % 40].0)
            .replace("{x}", &x)
    }

    /// What the answer depends on: intent and slot values, never the frame.
    pub fn answer_key(&self) -> (u16, u8, u8) {
        let extra = if intent_extra(self.intent) == Extra::None {
            0
        } else {
            self.extra
        };
        (self.intent, self.country, extra)
    }

    /// The synthetic answer.
    pub fn answer(&self) -> String {
        let (t, o) = intent_parts(self.intent);
        let (topic, _) = TOPICS[t];
        let (_, code) = COUNTRIES[self.country as usize % 40];
        let (i, c, x) = self.answer_key();
        format!(
            "The {topic} for a {} in {code} is policy {i}-{c}-{x}: see section {}.",
            OBJECTS[o],
            (u32::from(i) * 7 + u32::from(c) * 3 + u32::from(x)) % 97
        )
    }

    /// Uniformly random prompt.
    pub fn random(rng: &mut Rng) -> Self {
        Prompt {
            intent: rng.below(N_INTENTS) as u16,
            frame: rng.below(FRAMES.len()) as u8,
            country: rng.below(COUNTRIES.len()) as u8,
            extra: rng.below(10) as u8,
        }
    }
}

/// One prompt per (intent, frame): the distinct templates, used to learn idf.
pub fn template_prompts() -> Vec<Prompt> {
    let mut out = Vec::with_capacity(N_INTENTS * FRAMES.len());
    for intent in 0..N_INTENTS as u16 {
        for frame in 0..FRAMES.len() as u8 {
            out.push(Prompt {
                intent,
                frame,
                country: 0,
                extra: 0,
            });
        }
    }
    out
}

fn other_intent(rng: &mut Rng, a: u16, near: bool) -> u16 {
    let (ta, oa) = intent_parts(a);
    let extra = TOPICS[ta].1;
    let same_group: Vec<usize> = (0..TOPICS.len())
        .filter(|&t| TOPICS[t].1 == extra)
        .collect();
    loop {
        let (t, o) = if near {
            if rng.chance(0.5) {
                (ta, rng.below(OBJECTS.len()))
            } else {
                (*rng.pick(&same_group).unwrap_or(&ta), oa)
            }
        } else {
            (
                *rng.pick(&same_group).unwrap_or(&ta),
                rng.below(OBJECTS.len()),
            )
        };
        let b = (t * OBJECTS.len() + o) as u16;
        if b != a {
            return b;
        }
    }
}

/// Labelled pairs with **equal slots**: half positives (same intent, usually another frame)
/// and half negatives (another intent with the same slot kinds, mostly a near neighbour).
pub fn labelled_pairs(seed: u64, n: usize) -> Vec<(Prompt, Prompt)> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let a = Prompt::random(&mut rng);
        let b = if rng.chance(0.5) {
            let frame = if rng.chance(0.15) {
                a.frame
            } else {
                ((a.frame as usize + 1 + rng.below(FRAMES.len() - 1)) % FRAMES.len()) as u8
            };
            Prompt { frame, ..a }
        } else {
            let near = rng.chance(0.7);
            let intent = other_intent(&mut rng, a.intent, near);
            let frame = if rng.chance(0.5) {
                a.frame
            } else {
                rng.below(FRAMES.len()) as u8
            };
            Prompt { intent, frame, ..a }
        };
        out.push((a, b));
    }
    out
}

/// Pairs that differ only in slot values (same intent): negatives that only slot-aware keys
/// can tell apart. Used for the "no slots" baseline.
pub fn slot_negatives(seed: u64, n: usize) -> Vec<(Prompt, Prompt)> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        let a = Prompt::random(&mut rng);
        let mut b = a;
        if rng.chance(0.5) || intent_extra(a.intent) == Extra::None {
            b.country = ((a.country as usize + 1 + rng.below(39)) % 40) as u8;
        } else {
            b.extra = ((a.extra as usize + 1 + rng.below(9)) % 10) as u8;
        }
        if rng.chance(0.5) {
            b.frame = rng.below(FRAMES.len()) as u8;
        }
        out.push((a, b));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::SlotKind;
    use crate::template::analyze;

    #[test]
    fn every_prompt_has_exactly_the_expected_slots() {
        for intent in 0..N_INTENTS as u16 {
            for frame in 0..6u8 {
                for country in [0u8, 10, 20, 26, 39] {
                    for extra in [0u8, 3, 9] {
                        let p = Prompt {
                            intent,
                            frame,
                            country,
                            extra,
                        };
                        let t = analyze(&p.text());
                        let key = t.slots.key();
                        let mut want =
                            vec![(SlotKind::Country, COUNTRIES[country as usize].1.to_string())];
                        match intent_extra(intent) {
                            Extra::None => {}
                            Extra::Money => {
                                want.push((SlotKind::Money, AMOUNTS[extra as usize].1.to_string()))
                            }
                            Extra::Date => {
                                want.push((SlotKind::Date, DATES[extra as usize].1.to_string()))
                            }
                        }
                        want.sort();
                        assert_eq!(key, want, "{}", p.text());
                    }
                }
            }
        }
    }

    #[test]
    fn templates_depend_only_on_intent_and_frame() {
        let a = Prompt {
            intent: 130,
            frame: 2,
            country: 1,
            extra: 4,
        };
        let b = Prompt {
            country: 33,
            extra: 7,
            ..a
        };
        assert_eq!(analyze(&a.text()).text, analyze(&b.text()).text);
        let all: std::collections::HashSet<String> = template_prompts()
            .iter()
            .map(|p| analyze(&p.text()).text)
            .collect();
        assert_eq!(
            all.len(),
            N_INTENTS * FRAMES.len(),
            "templates must be distinct"
        );
    }

    #[test]
    fn pairs_are_labelled_consistently() {
        let pairs = labelled_pairs(9, 2000);
        let pos = pairs
            .iter()
            .filter(|(a, b)| a.answer_key() == b.answer_key())
            .count();
        assert!(pos > 800 && pos < 1200, "{pos}");
        for (a, b) in &pairs {
            assert_eq!(
                analyze(&a.text()).slots.key(),
                analyze(&b.text()).slots.key()
            );
            assert_eq!(a.answer_key() == b.answer_key(), a.answer() == b.answer());
        }
        assert_eq!(labelled_pairs(9, 50), labelled_pairs(9, 50));
        for (a, b) in slot_negatives(4, 500) {
            assert_ne!(a.answer_key(), b.answer_key());
            assert_ne!(
                analyze(&a.text()).slots.key(),
                analyze(&b.text()).slots.key()
            );
        }
    }
}
