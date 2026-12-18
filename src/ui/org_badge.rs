//! Organisation badge: a small lettered tile after a person's name, derived from the domain of
//! their email address (`name@brightwave.example` → a "b" tile). The colour is picked from the
//! whole domain, so everyone at the same company shares a badge and different companies get clearly
//! different colours (even when they start with the same letter). None for hidden emails, public mail
//! providers and bots, or when Settings ▸ Appearance ▸ "Show company badges" is off.

use gpui::*;
use mm_api::models::User;

use crate::theme::{color, metrics};

/// Automatic tile colours with clearly different hues (blue, green, pink, amber, violet, red, teal,
/// olive, magenta); all carry white text.
const ORG_COLORS: [u32; 9] = [0x2563eb, 0x15803d, 0xdb2777, 0xc2620a, 0x7c3aed, 0xdc2626, 0x0f766e, 0x4d7c0f, 0xc026d3];

/// Colours offered in Settings ▸ Appearance ▸ Company badges (the automatic ones plus yellow and slate).
pub const PICKER_COLORS: [u32; 11] =
    [0x2563eb, 0x0f766e, 0x15803d, 0x4d7c0f, 0xeab308, 0xc2620a, 0xdc2626, 0xdb2777, 0xc026d3, 0x7c3aed, 0x475569];

/// Text colour for a tile: dark on light colours (yellow), white otherwise.
pub fn text_on(bg: u32) -> u32 {
    let (r, g, b) = ((bg >> 16) & 0xff, (bg >> 8) & 0xff, bg & 0xff);
    if r * 299 + g * 587 + b * 114 > 150_000 { 0x1a1c1f } else { 0xffffff }
}

/// The automatic colour of a domain (before any choice in Settings).
pub fn auto_color(domain: &str) -> u32 {
    ORG_COLORS[index(domain)]
}

/// Mail providers anyone can sign up with, under any top-level domain (`hotmail.co.uk`).
const PROVIDER_NAMES: &[&str] = &[
    "gmail", "googlemail", "outlook", "hotmail", "live", "msn", "yahoo", "ymail", "gmx", "yandex", "aol",
    "protonmail", "proton", "icloud", "zoho", "mail", "fastmail", "tutanota", "tuta", "qq", "163", "126",
];

/// Provider domains whose name part is too common to match under any top-level domain.
const PROVIDER_DOMAINS: &[&str] = &[
    "me.com", "mac.com", "pm.me", "hey.com", "web.de", "t-online.de", "freenet.de", "orange.fr", "wanadoo.fr",
    "free.fr", "laposte.net", "libero.it", "wp.pl", "onet.pl", "seznam.cz", "ziggo.nl", "kpnmail.nl",
    "kpnplanet.nl", "hetnet.nl", "planet.nl", "home.nl", "xs4all.nl", "chello.nl", "telenet.be", "skynet.be",
    "proximus.be", "bluewin.ch", "btinternet.com", "comcast.net", "verizon.net", "att.net", "sbcglobal.net",
];

/// What a badge shows: the tile letter and colour, and the domain for the tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Org {
    pub domain: String,
    pub letter: String,
    pub color: u32,
}

/// FNV-1a of the domain: ids that differ only slightly still spread over the palette.
fn index(domain: &str) -> usize {
    let h = domain.bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193));
    (h % ORG_COLORS.len() as u32) as usize
}

/// The badge for an email address, or `None` for an empty / malformed address or a public
/// mail provider. Case-insensitive; a leading `mail.` is ignored.
pub fn org_of(email: &str) -> Option<Org> {
    let domain = email.trim().rsplit_once('@')?.1.trim().trim_end_matches('.').to_lowercase();
    let domain = domain.strip_prefix("mail.").filter(|d| d.contains('.')).map(str::to_owned).unwrap_or(domain);
    let (name, rest) = domain.split_once('.')?;
    if rest.is_empty() || PROVIDER_NAMES.contains(&name) || PROVIDER_DOMAINS.contains(&domain.as_str()) {
        return None;
    }
    let first = name.chars().find(|c| c.is_alphanumeric())?.to_lowercase().next()?;
    Some(Org { color: ORG_COLORS[index(&domain)], letter: first.to_string(), domain })
}

/// The badge element for a user, or nothing (setting off, bot, no usable email).
pub fn org_badge(user: &User, cx: &App) -> Option<AnyElement> {
    if user.is_bot || !crate::settings::settings(cx).org_badges {
        return None;
    }
    let mut org = org_of(&user.email)?;
    if let Some(c) = crate::settings::settings(cx).org_colors.get(&org.domain) {
        org.color = *c;
    }
    let tip: SharedString = org.domain.clone().into();
    Some(
        div()
            .id(SharedString::from(format!("org-badge-{}", org.domain)))
            .flex_none()
            .flex()
            .items_center()
            .child(tile(&org.letter, org.color, metrics::NAME_FONT))
            .tooltip(super::tooltip(tip))
            .into_any_element(),
    )
}

/// The lettered tile itself (also the preview in Settings).
pub fn tile(letter: &str, bg: u32, size: f32) -> Div {
    div()
        .size(px(size + 2.))
        .flex_none()
        .rounded(px(4.))
        .bg(color(bg))
        .flex()
        .items_center()
        .justify_center()
        .text_color(color(text_on(bg)))
        .text_size(px(size - 3.))
        .font_weight(FontWeight::BOLD)
        .child(SharedString::from(letter.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{ORG_COLORS, org_of};

    #[test]
    fn same_domain_same_badge() {
        let a = org_of("sam@brightwave.example").unwrap();
        let b = org_of("Someone.Else@BrightWave.EXAMPLE").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.letter, "b");
        assert_eq!(a.domain, "brightwave.example");
        assert_eq!(org_of("x@mail.brightwave.example").unwrap(), a);
        assert!(ORG_COLORS.contains(&org_of("x@9lives.example").unwrap().color));
    }

    #[test]
    fn different_domains_spread() {
        let colors: std::collections::HashSet<u32> =
            ["a.nl", "b.nl", "c.nl", "d.com", "e.io", "f.org", "g.de", "h.be"].iter().map(|d| org_of(&format!("x@{d}")).unwrap().color).collect();
        assert!(colors.len() > 4);
        // Same first letter, different company: still told apart.
        assert_ne!(org_of("x@bridgeway.example").unwrap().color, org_of("x@brightwave.example").unwrap().color);
    }

    #[test]
    fn readable_text() {
        assert_eq!(super::text_on(0xeab308), 0x1a1c1f, "dark text on yellow");
        assert_eq!(super::text_on(0x2563eb), 0xffffff);
    }

    #[test]
    fn no_badge_for_providers_and_bad_input() {
        for email in [
            "a@gmail.com", "a@GMAIL.COM", "a@googlemail.com", "a@outlook.com", "a@hotmail.co.uk", "a@live.nl",
            "a@icloud.com", "a@me.com", "a@yahoo.com", "a@proton.me", "a@protonmail.com", "a@gmx.de", "a@gmx.net",
            "a@ziggo.nl", "", "   ", "nobody", "a@", "a@localhost", "a@.nl",
        ] {
            assert_eq!(org_of(email), None, "{email}");
        }
    }
}
