//! Organisation badge: a small lettered tile after a person's name, derived from the domain of
//! their email address (`name@brightwave.example` → a blue "b"). The colour follows the letter, so
//! everyone with the same domain gets the same badge. None for hidden emails, public mail providers and
//! bots, or when Settings ▸ Appearance ▸ "Show company badges" is off.

use gpui::*;
use mm_api::models::User;

use crate::theme::{color, metrics};

/// Dark, saturated tile colours that carry white text, picked by letter (a, b, c, … wrapping
/// around), so "b" is blue.
const ORG_COLORS: [u32; 10] = [
    0x24613f, 0x2a5db0, 0x6b2f5c, 0x8a4b14, 0x1e5f74, 0x4b3a8c, 0x7a2e2e, 0x3d4f5c, 0x5a5a12, 0x1f3a68,
];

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

fn index(letter: char, domain: &str) -> usize {
    if letter.is_ascii_lowercase() {
        return (letter as u8 - b'a') as usize % ORG_COLORS.len();
    }
    // Digits and other scripts: FNV-1a of the domain.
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
    Some(Org { color: ORG_COLORS[index(first, &domain)], letter: first.to_string(), domain })
}

/// The badge element for a user, or nothing (setting off, bot, no usable email).
pub fn org_badge(user: &User, cx: &App) -> Option<AnyElement> {
    if user.is_bot || !crate::settings::settings(cx).org_badges {
        return None;
    }
    let org = org_of(&user.email)?;
    let size = metrics::NAME_FONT;
    let tip: SharedString = org.domain.clone().into();
    Some(
        div()
            .id(SharedString::from(format!("org-badge-{}", org.domain)))
            .flex_none()
            .flex()
            .items_center()
            .child(
                div()
                    .size(px(size + 2.))
                    .rounded(px(4.))
                    .bg(color(org.color))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(gpui::white())
                    .text_size(px(size - 3.))
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(org.letter)),
            )
            .tooltip(super::tooltip(tip))
            .into_any_element(),
    )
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
        assert_eq!(a.color, ORG_COLORS[1], "b is blue");
        assert!(ORG_COLORS.contains(&org_of("x@9lives.example").unwrap().color));
    }

    #[test]
    fn different_domains_spread() {
        let colors: std::collections::HashSet<u32> =
            ["a.nl", "b.nl", "c.nl", "d.com", "e.io", "f.org", "g.de", "h.be"].iter().map(|d| org_of(&format!("x@{d}")).unwrap().color).collect();
        assert!(colors.len() > 3);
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
