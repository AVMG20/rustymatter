//! System emoji with Mattermost's shortcodes (`:+1:`, `:thumbsup:`, `:white_check_mark:`, …).
//!
//! The table is generated from emojibase-data by `tools/gen_emoji.py`. Custom server emoji are
//! not in here; the app resolves those.

use std::borrow::Cow;

use unicode_segmentation::UnicodeSegmentation;

mod data;

/// One system emoji.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emoji {
    /// Primary shortcode, without colons.
    pub name: &'static str,
    /// Other shortcodes for the same emoji.
    pub aliases: &'static [&'static str],
    /// The emoji itself (fully qualified).
    pub unicode: &'static str,
    pub category: Category,
    /// Whether the five skin tone variants exist (see [`Emoji::with_skin_tone`]).
    pub skin_tones: bool,
}

/// Picker categories, in Mattermost's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    SmileysEmotion,
    PeopleBody,
    AnimalsNature,
    FoodDrink,
    TravelPlaces,
    Activities,
    Objects,
    Symbols,
    Flags,
}

impl Category {
    /// Mattermost's category id.
    pub fn id(self) -> &'static str {
        match self {
            Category::SmileysEmotion => "smileys-emotion",
            Category::PeopleBody => "people-body",
            Category::AnimalsNature => "animals-nature",
            Category::FoodDrink => "food-drink",
            Category::TravelPlaces => "travel-places",
            Category::Activities => "activities",
            Category::Objects => "objects",
            Category::Symbols => "symbols",
            Category::Flags => "flags",
        }
    }

    /// Heading shown in the picker.
    pub fn label(self) -> &'static str {
        match self {
            Category::SmileysEmotion => "Smileys & Emotion",
            Category::PeopleBody => "People & Body",
            Category::AnimalsNature => "Animals & Nature",
            Category::FoodDrink => "Food & Drink",
            Category::TravelPlaces => "Travel & Places",
            Category::Activities => "Activities",
            Category::Objects => "Objects",
            Category::Symbols => "Symbols",
            Category::Flags => "Flags",
        }
    }
}

/// Fitzpatrick skin tone modifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkinTone {
    Light,
    MediumLight,
    Medium,
    MediumDark,
    Dark,
}

impl SkinTone {
    pub const ALL: [SkinTone; 5] = [
        SkinTone::Light,
        SkinTone::MediumLight,
        SkinTone::Medium,
        SkinTone::MediumDark,
        SkinTone::Dark,
    ];

    /// The modifier character (U+1F3FB…U+1F3FF).
    pub fn modifier(self) -> char {
        match self {
            SkinTone::Light => '\u{1F3FB}',
            SkinTone::MediumLight => '\u{1F3FC}',
            SkinTone::Medium => '\u{1F3FD}',
            SkinTone::MediumDark => '\u{1F3FE}',
            SkinTone::Dark => '\u{1F3FF}',
        }
    }

    /// Mattermost's shortcode suffix: `:+1_medium_skin_tone:`.
    pub fn suffix(self) -> &'static str {
        match self {
            SkinTone::Light => "_light_skin_tone",
            SkinTone::MediumLight => "_medium_light_skin_tone",
            SkinTone::Medium => "_medium_skin_tone",
            SkinTone::MediumDark => "_medium_dark_skin_tone",
            SkinTone::Dark => "_dark_skin_tone",
        }
    }

    fn from_modifier(c: char) -> Option<SkinTone> {
        SkinTone::ALL.into_iter().find(|t| t.modifier() == c)
    }
}

impl Emoji {
    /// This emoji in a skin tone, or unchanged when it has no skin tone variants.
    pub fn with_skin_tone(&self, tone: SkinTone) -> String {
        if !self.skin_tones {
            return self.unicode.to_owned();
        }
        let mut chars = self.unicode.chars();
        let mut out = String::with_capacity(self.unicode.len() + 4);
        out.extend(chars.next());
        out.push(tone.modifier());
        let rest = chars.as_str();
        out.push_str(rest.strip_prefix('\u{FE0F}').unwrap_or(rest));
        out
    }

    /// Whether the system emoji font can draw it (see [`NOT_DRAWABLE`]). Pickers and
    /// autocomplete offer only drawable emoji.
    pub fn drawable(&self) -> bool {
        !NOT_DRAWABLE.contains(&self.name)
    }

    /// All shortcodes: the primary name, then the aliases.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.name).chain(self.aliases.iter().copied())
    }
}

/// Emoji 17.0 additions that Apple Color Emoji (macOS 26) has no glyph for: they draw as the
/// missing-glyph box. Found with `tools/scan_emoji.swift`, which lays every emoji and skin tone
/// variant out with CoreText; rerun it after a table or macOS update and trim this list.
const NOT_DRAWABLE: [&str; 9] = [
    "cracking_face",
    "leftwards_thumb",
    "rightwards_thumb",
    "monarch_butterfly",
    "pickle",
    "lighthouse",
    "meteor",
    "eraser",
    "net_with_handle",
];

fn at(category: u8, index: u16) -> &'static Emoji {
    &data::CATEGORIES[category as usize].1[index as usize]
}

/// Looks an emoji up by shortcode (without colons). Exact match on name or alias; use
/// [`resolve`] to also understand skin tone suffixes.
pub fn by_name(shortcode: &str) -> Option<&'static Emoji> {
    let table = &data::BY_NAME;
    let found = table
        .binary_search_by(|(name, _, _)| name.as_bytes().cmp(shortcode.as_bytes()))
        .ok()?;
    let (_, category, index) = table[found];
    Some(at(category, index))
}

/// The emoji for a shortcode, including Mattermost's skin tone forms such as
/// `+1_medium_dark_skin_tone` and lookups that differ only in case.
pub fn resolve(shortcode: &str) -> Option<(&'static Emoji, Cow<'static, str>)> {
    if let Some(emoji) = by_name(shortcode) {
        return Some((emoji, Cow::Borrowed(emoji.unicode)));
    }
    for tone in SkinTone::ALL {
        if let Some(base) = shortcode.strip_suffix(tone.suffix())
            && let Some(emoji) = by_name(base).filter(|e| e.skin_tones)
        {
            return Some((emoji, Cow::Owned(emoji.with_skin_tone(tone))));
        }
    }
    if shortcode.bytes().any(|b| b.is_ascii_uppercase()) {
        return resolve(&shortcode.to_ascii_lowercase());
    }
    None
}

/// Looks an emoji up by its characters. Variation selectors are ignored and a skin-toned
/// emoji finds its base emoji.
pub fn by_unicode(s: &str) -> Option<&'static Emoji> {
    fn find(key: &str) -> Option<&'static Emoji> {
        let table = &data::BY_UNICODE;
        let found = table
            .binary_search_by(|(unicode, _, _)| unicode.as_bytes().cmp(key.as_bytes()))
            .ok()?;
        let (_, category, index) = table[found];
        Some(at(category, index))
    }
    if s.is_empty()
        || s.is_ascii() && !s.contains(['#', '*']) && !s.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    let plain: String = s.chars().filter(|c| *c != '\u{FE0F}').collect();
    find(&plain).or_else(|| {
        let untoned: String = plain
            .chars()
            .filter(|c| SkinTone::from_modifier(*c).is_none())
            .collect();
        (untoned.len() != plain.len())
            .then(|| find(&untoned))
            .flatten()
    })
}

/// Emoji whose name or alias starts with `prefix` (case-insensitive), best matches first: an
/// exact name, then names starting with the prefix in picker order, then names containing it.
pub fn search(prefix: &str, limit: usize) -> Vec<&'static Emoji> {
    let needle = prefix.trim_matches(':').to_ascii_lowercase();
    let mut out: Vec<&'static Emoji> = Vec::new();
    if limit == 0 {
        return out;
    }
    let all = || data::CATEGORIES.iter().flat_map(|(_, list)| list.iter()).filter(|e| e.drawable());
    if needle.is_empty() {
        return all().take(limit).collect();
    }
    let push = |emoji: &'static Emoji, out: &mut Vec<&'static Emoji>| {
        if out.len() < limit && !out.iter().any(|e| std::ptr::eq(*e, emoji)) {
            out.push(emoji);
        }
    };
    if let Some(exact) = by_name(&needle).filter(|e| e.drawable()) {
        push(exact, &mut out);
    }
    for emoji in all().filter(|e| e.name.starts_with(&needle)) {
        push(emoji, &mut out);
    }
    for emoji in all().filter(|e| e.aliases.iter().any(|a| a.starts_with(&needle))) {
        push(emoji, &mut out);
    }
    if out.len() < limit {
        for emoji in all().filter(|e| e.names().any(|n| n.contains(&needle))) {
            push(emoji, &mut out);
        }
    }
    out
}

/// All emoji, grouped by category in picker order (including ones that aren't
/// [`drawable`](Emoji::drawable)).
pub fn categories() -> &'static [(Category, &'static [Emoji])] {
    &data::CATEGORIES
}

/// Splits text into emoji (as found by [`by_unicode`]) and everything else.
pub(crate) fn segments(text: &str) -> impl Iterator<Item = (&str, Option<&'static Emoji>)> {
    text.graphemes(true)
        .map(|cluster| (cluster, by_unicode(cluster)))
}

/// The shortcode of one typed emoji (a grapheme cluster), with Mattermost's skin tone suffix
/// (`+1_medium_skin_tone`). `None` for anything that isn't an emoji or draws as a text symbol.
pub fn shortcode_of(cluster: &str) -> Option<String> {
    let found = by_unicode(cluster).filter(|_| presents_as_emoji(cluster))?;
    let tone = cluster.chars().find_map(SkinTone::from_modifier).filter(|_| found.skin_tones);
    Some(match tone {
        Some(t) => format!("{}{}", found.name, t.suffix()),
        None => found.name.to_owned(),
    })
}

/// Whether a cluster that [`by_unicode`] found draws as a colour emoji rather than a text
/// symbol: sequences (variation selector, skin tone, keycap, ZWJ, flag) always do; a lone
/// character outside the BMP does too; a lone BMP character (`©`, `™`, `❤`, `↔`) only when its
/// default presentation is emoji (Unicode's `Emoji_Presentation`, like `⚡` or `✅`).
pub(crate) fn presents_as_emoji(cluster: &str) -> bool {
    /// BMP code points with `Emoji_Presentation=Yes` (Unicode 15.1 emoji-data.txt).
    const BMP_EMOJI_PRESENTATION: &[(u32, u32)] = &[
        (0x231A, 0x231B),
        (0x23E9, 0x23EC),
        (0x23F0, 0x23F0),
        (0x23F3, 0x23F3),
        (0x25FD, 0x25FE),
        (0x2614, 0x2615),
        (0x2648, 0x2653),
        (0x267F, 0x267F),
        (0x2693, 0x2693),
        (0x26A1, 0x26A1),
        (0x26AA, 0x26AB),
        (0x26BD, 0x26BE),
        (0x26C4, 0x26C5),
        (0x26CE, 0x26CE),
        (0x26D4, 0x26D4),
        (0x26EA, 0x26EA),
        (0x26F2, 0x26F3),
        (0x26F5, 0x26F5),
        (0x26FA, 0x26FA),
        (0x26FD, 0x26FD),
        (0x2705, 0x2705),
        (0x270A, 0x270B),
        (0x2728, 0x2728),
        (0x274C, 0x274C),
        (0x274E, 0x274E),
        (0x2753, 0x2755),
        (0x2757, 0x2757),
        (0x2795, 0x2797),
        (0x27B0, 0x27B0),
        (0x27BF, 0x27BF),
        (0x2B1B, 0x2B1C),
        (0x2B50, 0x2B50),
        (0x2B55, 0x2B55),
    ];
    let mut chars = cluster.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return true;
    };
    let c = c as u32;
    c > 0xFFFF
        || BMP_EMOJI_PRESENTATION
            .iter()
            .any(|&(lo, hi)| (lo..=hi).contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_aliases() {
        let thumbs = by_name("+1").unwrap();
        assert_eq!(thumbs.unicode, "👍");
        assert!(std::ptr::eq(thumbs, by_name("thumbsup").unwrap()));
        assert_eq!(by_name("white_check_mark").unwrap().unicode, "✅");
        assert_eq!(by_name("tada").unwrap().unicode, "🎉");
        assert_eq!(by_name("heart").unwrap().unicode, "❤️");
        assert_eq!(by_name("flag-nl").unwrap().unicode, "🇳🇱");
        assert!(std::ptr::eq(
            by_name("flag-nl").unwrap(),
            by_name("netherlands").unwrap()
        ));
        assert!(by_name("definitely_not_an_emoji").is_none());
        assert!(by_name("").is_none());
        assert!(by_name("Tada").is_none());
        assert_eq!(resolve("TADA").unwrap().1, "🎉");
    }

    #[test]
    fn tables_are_sorted_and_consistent() {
        assert!(
            data::BY_NAME
                .windows(2)
                .all(|w| w[0].0.as_bytes() < w[1].0.as_bytes())
        );
        assert!(
            data::BY_UNICODE
                .windows(2)
                .all(|w| w[0].0.as_bytes() < w[1].0.as_bytes())
        );
        let mut total = 0;
        for (category, list) in categories() {
            assert!(!list.is_empty());
            for emoji in *list {
                total += 1;
                assert_eq!(emoji.category, *category);
                for name in emoji.names() {
                    assert!(std::ptr::eq(by_name(name).unwrap(), emoji), "{name}");
                }
                assert!(by_unicode(emoji.unicode).is_some(), "{}", emoji.name);
            }
        }
        assert!(total > 1800);
        let order: Vec<Category> = categories().iter().map(|(c, _)| *c).collect();
        assert_eq!(order.first(), Some(&Category::SmileysEmotion));
        assert_eq!(order.last(), Some(&Category::Flags));
        assert_eq!(order.len(), 9);
        assert_eq!(Category::PeopleBody.id(), "people-body");
    }

    #[test]
    fn undrawable_emoji_are_left_out_of_search() {
        for name in NOT_DRAWABLE {
            let emoji = by_name(name).unwrap_or_else(|| panic!("{name} is not in the table"));
            assert!(!emoji.drawable());
            assert!(!search(name, 50).iter().any(|e| std::ptr::eq(*e, emoji)), "{name}");
        }
        assert!(by_name("grinning").unwrap().drawable());
        assert_eq!(search("grinning", 1)[0].name, "grinning");
    }

    #[test]
    fn skin_tones() {
        let wave = by_name("wave").unwrap();
        assert!(wave.skin_tones);
        assert_eq!(wave.with_skin_tone(SkinTone::Medium), "👋🏽");
        assert_eq!(
            by_name("tada").unwrap().with_skin_tone(SkinTone::Dark),
            "🎉"
        );
        // Emoji with a variation selector lose it when toned.
        let point = by_name("point_up").unwrap();
        assert_eq!(point.unicode, "☝️");
        assert_eq!(point.with_skin_tone(SkinTone::Light), "☝🏻");
        // ZWJ sequences get the modifier after the first person.
        assert_eq!(
            by_name("male-technologist")
                .unwrap()
                .with_skin_tone(SkinTone::Dark),
            "👨🏿‍💻"
        );

        let (emoji, unicode) = resolve("+1_medium_dark_skin_tone").unwrap();
        assert_eq!((emoji.name, unicode.as_ref()), ("+1", "👍🏾"));
        assert_eq!(resolve("thumbsup_light_skin_tone").unwrap().1, "👍🏻");
        assert!(resolve("tada_light_skin_tone").is_none());
        assert_eq!(SkinTone::ALL.len(), 5);
    }

    #[test]
    fn unicode_lookup() {
        assert_eq!(by_unicode("👍").unwrap().name, "+1");
        assert_eq!(by_unicode("👍🏽").unwrap().name, "+1");
        assert_eq!(by_unicode("❤").unwrap().name, "heart");
        assert_eq!(by_unicode("❤️").unwrap().name, "heart");
        assert_eq!(by_unicode("🇳🇱").unwrap().name, "flag-nl");
        assert_eq!(by_unicode("👨‍💻").unwrap().name, "male-technologist");
        assert!(by_unicode("a").is_none());
        assert!(by_unicode("").is_none());
        assert!(by_unicode("1").is_none());
        assert!(by_unicode("1️⃣").is_some());
    }

    #[test]
    fn searching() {
        let hits = search("thumbs", 10);
        assert_eq!(hits[0].name, "+1");
        assert!(hits.iter().any(|e| e.name == "-1"));
        assert_eq!(search("tada", 5)[0].name, "tada");
        assert_eq!(search(":smi", 3).len(), 3);
        assert!(
            search("smi", 50)
                .iter()
                .all(|e| e.names().any(|n| n.contains("smi")))
        );
        assert!(search("zzzzzz", 5).is_empty());
        assert!(search("a", 0).is_empty());
        assert_eq!(search("", 4).len(), 4);
        // No duplicates.
        let hits = search("heart", 100);
        for (i, a) in hits.iter().enumerate() {
            assert!(hits[i + 1..].iter().all(|b| !std::ptr::eq(*a, *b)));
        }
        assert_eq!(hits[0].name, "heart");
    }
}
