//! Time formatting helpers (local time zone).
//!
//! All inputs are Mattermost timestamps: milliseconds since the Unix epoch.
use jiff::{Timestamp, Zoned, civil::Date, tz::TimeZone};

/// Milliseconds since the Unix epoch, now.
pub fn now_ms() -> i64 {
    Timestamp::now().as_millisecond()
}

fn zoned_in(ms: i64, tz: &TimeZone) -> Zoned {
    Timestamp::from_millisecond(ms).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(tz.clone())
}

fn zoned(ms: i64) -> Zoned {
    zoned_in(ms, &TimeZone::system())
}

/// A stable number per local calendar day (days since year 0), for date separators and grouping.
pub fn day_key(ms: i64) -> i32 {
    day_key_of(zoned(ms).date())
}

fn day_key_of(d: Date) -> i32 {
    d.year() as i32 * 372 + (d.month() as i32 - 1) * 31 + d.day() as i32
}

/// Whether two timestamps fall on the same local day.
pub fn same_day(a: i64, b: i64) -> bool {
    day_key(a) == day_key(b)
}

static CLOCK24: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets the clock every time in the app uses (Mattermost's `use_military_time` display
/// preference of the active account; the message list applies it as it renders).
pub fn set_clock24(h24: bool) {
    CLOCK24.store(h24, std::sync::atomic::Ordering::Relaxed);
}

/// Whether times show on the 24-hour clock (see [`set_clock24`]).
pub fn clock24() -> bool {
    CLOCK24.load(std::sync::atomic::Ordering::Relaxed)
}

fn hm(z: &Zoned, h24: bool) -> String {
    z.strftime(if h24 { "%H:%M" } else { "%-I:%M %p" }).to_string()
}

/// "14:02" or "2:02" (no AM/PM): the hover time of a grouped message, under its header's time.
pub fn clock_short_as(ms: i64, h24: bool) -> String {
    zoned(ms).strftime(if h24 { "%H:%M" } else { "%-I:%M" }).to_string()
}

/// "14:02" or "2:02 PM", by the app's clock setting.
pub fn clock(ms: i64) -> String {
    clock_as(ms, clock24())
}

/// "14:02" with the 24-hour clock, else "2:02 PM" (Mattermost's `use_military_time`).
pub fn clock_as(ms: i64, h24: bool) -> String {
    hm(&zoned(ms), h24)
}

/// "Tuesday, 15 December 2026 at 14:02:31" (or "at 2:02:31 PM").
pub fn full(ms: i64) -> String {
    full_in(ms, &TimeZone::system(), clock24())
}

fn full_in(ms: i64, tz: &TimeZone, h24: bool) -> String {
    zoned_in(ms, tz).strftime(if h24 { "%A, %-d %B %Y at %H:%M:%S" } else { "%A, %-d %B %Y at %-I:%M:%S %p" }).to_string()
}

/// "Today", "Yesterday", "Monday, 14 December" (with the year when it is not the current one).
pub fn day_label(ms: i64) -> String {
    day_label_in(ms, now_ms(), &TimeZone::system())
}

fn day_label_in(ms: i64, now: i64, tz: &TimeZone) -> String {
    let z = zoned_in(ms, tz);
    let today = zoned_in(now, tz).date();
    let d = z.date();
    if d == today {
        "Today".into()
    } else if today.yesterday().is_ok_and(|y| y == d) {
        "Yesterday".into()
    } else if d.year() == today.year() {
        z.strftime("%A, %-d %B").to_string()
    } else {
        z.strftime("%A, %-d %B %Y").to_string()
    }
}

/// A day inside a sentence: "today", "yesterday", "on 12 December 2026"
/// (e.g. "Created by Alex today." / "Created by Alex on 12 December 2026.").
pub fn day_phrase(ms: i64) -> String {
    day_phrase_in(ms, now_ms(), &TimeZone::system())
}

fn day_phrase_in(ms: i64, now: i64, tz: &TimeZone) -> String {
    let z = zoned_in(ms, tz);
    let today = zoned_in(now, tz).date();
    let d = z.date();
    if d == today {
        "today".into()
    } else if today.yesterday().is_ok_and(|y| y == d) {
        "yesterday".into()
    } else {
        format!("on {}", z.strftime("%-d %B %Y"))
    }
}

/// Short date for compact places: "14:02" (or "2:02 PM") today, "Yesterday", "14 Dec", "14 Dec 2025".
pub fn short(ms: i64) -> String {
    short_in(ms, now_ms(), &TimeZone::system(), clock24())
}

fn short_in(ms: i64, now: i64, tz: &TimeZone, h24: bool) -> String {
    let z = zoned_in(ms, tz);
    let today = zoned_in(now, tz).date();
    let d = z.date();
    if d == today {
        hm(&z, h24)
    } else if today.yesterday().is_ok_and(|y| y == d) {
        "Yesterday".into()
    } else if d.year() == today.year() {
        z.strftime("%-d %b").to_string()
    } else {
        z.strftime("%-d %b %Y").to_string()
    }
}

/// "just now", "5 min ago", "2 h ago", "3 d ago", then a short date.
pub fn relative(ms: i64) -> String {
    relative_to(ms, now_ms())
}

pub fn relative_to(ms: i64, now: i64) -> String {
    let secs = (now - ms).max(0) / 1000;
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => format!("{} h ago", secs / 3600),
        86_400..=604_799 => format!("{} d ago", secs / 86_400),
        _ => short(ms),
    }
}

/// Local wall-clock time in a named IANA zone ("14:02" / "2:02 PM"), for the profile popover.
/// `None` when the zone is unknown or equals the system zone's current offset.
pub fn clock_in_zone(zone: &str, now: i64) -> Option<String> {
    let tz = TimeZone::get(zone).ok()?;
    let there = zoned_in(now, &tz);
    let here = zoned_in(now, &TimeZone::system());
    if there.offset() == here.offset() {
        return None;
    }
    Some(hm(&there, clock24()))
}

/// "2026-12-16 at 12.34.56" (names of pasted images, like macOS screenshots).
pub fn pasted_stamp(ms: i64) -> String {
    zoned(ms).strftime("%Y-%m-%d at %H.%M.%S").to_string()
}

/// Local date as `YYYY-MM-DD` (search filters).
pub fn iso_date(ms: i64) -> String {
    zoned(ms).strftime("%Y-%m-%d").to_string()
}

/// Human file size: "512 B", "1.4 KB", "12 MB".
pub fn file_size(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes.max(0) as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes.max(0))
    } else if value >= 10. {
        format!("{:.0} {}", value, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-15 14:02:31 UTC
    const T: i64 = 1_797_343_351_000;

    #[test]
    fn full_format() {
        assert_eq!(full_in(T, &TimeZone::UTC, true), "Tuesday, 15 December 2026 at 14:02:31");
        assert_eq!(full_in(T, &TimeZone::UTC, false), "Tuesday, 15 December 2026 at 2:02:31 PM");
    }

    #[test]
    fn day_labels() {
        let tz = TimeZone::UTC;
        assert_eq!(day_label_in(T, T + 60_000, &tz), "Today");
        assert_eq!(day_label_in(T - 86_400_000, T, &tz), "Yesterday");
        assert_eq!(day_label_in(T - 2 * 86_400_000, T, &tz), "Sunday, 13 December");
        assert_eq!(day_label_in(T - 400 * 86_400_000, T, &tz), "Monday, 10 November 2025");
    }

    #[test]
    fn day_phrases() {
        let tz = TimeZone::UTC;
        assert_eq!(day_phrase_in(T, T + 60_000, &tz), "today");
        assert_eq!(day_phrase_in(T, T + 86_400_000, &tz), "yesterday");
        assert_eq!(day_phrase_in(T, T + 5 * 86_400_000, &tz), "on 15 December 2026");
    }

    #[test]
    fn short_labels() {
        let tz = TimeZone::UTC;
        assert_eq!(short_in(T, T, &tz, true), "14:02");
        assert_eq!(short_in(T, T, &tz, false), "2:02 PM");
        assert_eq!(short_in(T - 86_400_000, T, &tz, false), "Yesterday");
        assert_eq!(short_in(T - 5 * 86_400_000, T, &tz, true), "10 Dec");
    }

    #[test]
    fn relative_labels() {
        assert_eq!(relative_to(T - 5_000, T), "just now");
        assert_eq!(relative_to(T - 5 * 60_000, T), "5 min ago");
        assert_eq!(relative_to(T - 2 * 3_600_000, T), "2 h ago");
        assert_eq!(relative_to(T - 3 * 86_400_000, T), "3 d ago");
    }

    #[test]
    fn sizes() {
        assert_eq!(file_size(512), "512 B");
        assert_eq!(file_size(1500), "1.5 KB");
        assert_eq!(file_size(12 * 1024 * 1024), "12 MB");
    }

    #[test]
    fn day_keys_differ_across_days() {
        assert_ne!(day_key_of(Date::constant(2026, 12, 31)), day_key_of(Date::constant(2027, 1, 1)));
        assert!(day_key_of(Date::constant(2026, 12, 31)) < day_key_of(Date::constant(2027, 1, 1)));
    }
}
