//! Time zones of events: a `TZID` resolved to an IANA zone (the database
//! bundled with `jiff`, or the system's), through the Windows zone names
//! Outlook writes (the CLDR table, territory 001), or, for a made-up zone,
//! the item's own `VTIMEZONE` turned into a POSIX rule. A `TZID` none of
//! these can resolve gives `None`: the time is then read as floating (the
//! viewer's own zone), never moved by a guessed offset.

use jiff::tz::{Offset, TimeZone};
use serde::{Deserialize, Serialize};

use super::ical::Component;

/// Most characters of a `TZID` looked up.
pub const MAX_TZID_CHARS: usize = 128;
/// Most observances (`STANDARD`, `DAYLIGHT`) of one `VTIMEZONE` read.
pub const MAX_OBSERVANCES: usize = 200;

/// A zone as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "k", content = "v", rename_all = "snake_case")]
pub enum ZoneSpec {
    /// An IANA zone (`Europe/Berlin`).
    Iana(String),
    /// A POSIX rule made from the item's `VTIMEZONE` (no IANA name).
    Posix(String),
    /// A fixed offset in seconds east of UTC.
    Fixed(i32),
}

impl ZoneSpec {
    /// The zone, or `None` when it cannot be built (any more).
    pub fn time_zone(&self) -> Option<TimeZone> {
        match self {
            Self::Iana(name) => TimeZone::get(name).ok(),
            Self::Posix(rule) => TimeZone::posix(rule).ok(),
            Self::Fixed(secs) => Offset::from_seconds(*secs).ok().map(TimeZone::fixed),
        }
    }

    /// The IANA name, when it is one.
    pub fn iana(&self) -> Option<&str> {
        match self {
            Self::Iana(name) => Some(name),
            _ => None,
        }
    }
}

/// Whether `name` may be looked up in the zone database: ASCII letters,
/// digits, `/ _ + -`, no empty or dot segment, at most 64 characters.
pub fn plausible_zone_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-'))
        && name
            .split('/')
            .all(|s| !s.is_empty() && !s.starts_with('.'))
}

/// The IANA zone named `name`, when the database knows it.
pub fn iana(name: &str) -> Option<ZoneSpec> {
    if !plausible_zone_name(name) {
        return None;
    }
    TimeZone::get(name).ok()?;
    Some(ZoneSpec::Iana(name.to_owned()))
}

/// Windows zone names → IANA (CLDR `windowsZones.xml`, territory 001).
const WINDOWS_ZONES: &[(&str, &str)] = &[
    ("Dateline Standard Time", "Etc/GMT+12"),
    ("UTC-11", "Etc/GMT+11"),
    ("Hawaiian Standard Time", "Pacific/Honolulu"),
    ("Alaskan Standard Time", "America/Anchorage"),
    ("Pacific Standard Time (Mexico)", "America/Tijuana"),
    ("Pacific Standard Time", "America/Los_Angeles"),
    ("US Mountain Standard Time", "America/Phoenix"),
    ("Mountain Standard Time (Mexico)", "America/Mazatlan"),
    ("Mountain Standard Time", "America/Denver"),
    ("Central America Standard Time", "America/Guatemala"),
    ("Central Standard Time (Mexico)", "America/Mexico_City"),
    ("Central Standard Time", "America/Chicago"),
    ("Canada Central Standard Time", "America/Regina"),
    ("SA Pacific Standard Time", "America/Bogota"),
    ("US Eastern Standard Time", "America/Indiana/Indianapolis"),
    ("Eastern Standard Time", "America/New_York"),
    ("Venezuela Standard Time", "America/Caracas"),
    ("Paraguay Standard Time", "America/Asuncion"),
    ("Atlantic Standard Time", "America/Halifax"),
    ("Central Brazilian Standard Time", "America/Cuiaba"),
    ("SA Western Standard Time", "America/La_Paz"),
    ("Pacific SA Standard Time", "America/Santiago"),
    ("Newfoundland Standard Time", "America/St_Johns"),
    ("E. South America Standard Time", "America/Sao_Paulo"),
    ("Argentina Standard Time", "America/Argentina/Buenos_Aires"),
    ("SA Eastern Standard Time", "America/Cayenne"),
    ("Greenland Standard Time", "America/Nuuk"),
    ("Montevideo Standard Time", "America/Montevideo"),
    ("UTC-02", "Etc/GMT+2"),
    ("Azores Standard Time", "Atlantic/Azores"),
    ("Cape Verde Standard Time", "Atlantic/Cape_Verde"),
    ("UTC", "Etc/UTC"),
    ("Coordinated Universal Time", "Etc/UTC"),
    ("GMT Standard Time", "Europe/London"),
    ("Greenwich Standard Time", "Atlantic/Reykjavik"),
    ("Morocco Standard Time", "Africa/Casablanca"),
    ("W. Europe Standard Time", "Europe/Berlin"),
    ("Central Europe Standard Time", "Europe/Budapest"),
    ("Romance Standard Time", "Europe/Paris"),
    ("Central European Standard Time", "Europe/Warsaw"),
    ("W. Central Africa Standard Time", "Africa/Lagos"),
    ("Jordan Standard Time", "Asia/Amman"),
    ("GTB Standard Time", "Europe/Bucharest"),
    ("Middle East Standard Time", "Asia/Beirut"),
    ("Egypt Standard Time", "Africa/Cairo"),
    ("E. Europe Standard Time", "Europe/Chisinau"),
    ("Syria Standard Time", "Asia/Damascus"),
    ("South Africa Standard Time", "Africa/Johannesburg"),
    ("FLE Standard Time", "Europe/Kyiv"),
    ("Israel Standard Time", "Asia/Jerusalem"),
    ("Kaliningrad Standard Time", "Europe/Kaliningrad"),
    ("Namibia Standard Time", "Africa/Windhoek"),
    ("Arabic Standard Time", "Asia/Baghdad"),
    ("Turkey Standard Time", "Europe/Istanbul"),
    ("Arab Standard Time", "Asia/Riyadh"),
    ("Belarus Standard Time", "Europe/Minsk"),
    ("Russian Standard Time", "Europe/Moscow"),
    ("E. Africa Standard Time", "Africa/Nairobi"),
    ("Iran Standard Time", "Asia/Tehran"),
    ("Arabian Standard Time", "Asia/Dubai"),
    ("Azerbaijan Standard Time", "Asia/Baku"),
    ("Mauritius Standard Time", "Indian/Mauritius"),
    ("Georgian Standard Time", "Asia/Tbilisi"),
    ("Afghanistan Standard Time", "Asia/Kabul"),
    ("West Asia Standard Time", "Asia/Tashkent"),
    ("Ekaterinburg Standard Time", "Asia/Yekaterinburg"),
    ("Pakistan Standard Time", "Asia/Karachi"),
    ("India Standard Time", "Asia/Kolkata"),
    ("Sri Lanka Standard Time", "Asia/Colombo"),
    ("Nepal Standard Time", "Asia/Kathmandu"),
    ("Central Asia Standard Time", "Asia/Almaty"),
    ("Bangladesh Standard Time", "Asia/Dhaka"),
    ("Myanmar Standard Time", "Asia/Yangon"),
    ("SE Asia Standard Time", "Asia/Bangkok"),
    ("N. Central Asia Standard Time", "Asia/Novosibirsk"),
    ("North Asia Standard Time", "Asia/Krasnoyarsk"),
    ("China Standard Time", "Asia/Shanghai"),
    ("Singapore Standard Time", "Asia/Singapore"),
    ("W. Australia Standard Time", "Australia/Perth"),
    ("Taipei Standard Time", "Asia/Taipei"),
    ("Ulaanbaatar Standard Time", "Asia/Ulaanbaatar"),
    ("Tokyo Standard Time", "Asia/Tokyo"),
    ("Korea Standard Time", "Asia/Seoul"),
    ("Yakutsk Standard Time", "Asia/Yakutsk"),
    ("Cen. Australia Standard Time", "Australia/Adelaide"),
    ("AUS Central Standard Time", "Australia/Darwin"),
    ("E. Australia Standard Time", "Australia/Brisbane"),
    ("AUS Eastern Standard Time", "Australia/Sydney"),
    ("West Pacific Standard Time", "Pacific/Port_Moresby"),
    ("Tasmania Standard Time", "Australia/Hobart"),
    ("Vladivostok Standard Time", "Asia/Vladivostok"),
    ("New Zealand Standard Time", "Pacific/Auckland"),
    ("Fiji Standard Time", "Pacific/Fiji"),
    ("Tonga Standard Time", "Pacific/Tongatapu"),
    ("Samoa Standard Time", "Pacific/Apia"),
];

/// The IANA zone of a Windows zone name.
pub fn windows_zone(name: &str) -> Option<&'static str> {
    WINDOWS_ZONES
        .iter()
        .find(|(w, _)| w.eq_ignore_ascii_case(name))
        .map(|(_, iana)| *iana)
}

/// Resolves `tzid` with the item's zones (`VTIMEZONE` components).
pub fn resolve(tzid: &str, zones: &[&Component]) -> Option<ZoneSpec> {
    let tzid = tzid.trim().trim_matches('"');
    if tzid.is_empty() || tzid.chars().count() > MAX_TZID_CHARS {
        return None;
    }
    if let Some(z) = iana(tzid) {
        return Some(z);
    }
    // Prefixed forms ("/mozilla.org/20050126_1/Europe/Berlin",
    // "/softwarestudio.org/Olson_20011030_5/America/New_York"): the last
    // two or three segments.
    let segments: Vec<&str> = tzid.split('/').filter(|s| !s.is_empty()).collect();
    for take in [3usize, 2] {
        if segments.len() > take {
            let tail = segments[segments.len() - take..].join("/");
            if let Some(z) = iana(&tail) {
                return Some(z);
            }
        }
    }
    if let Some(name) = windows_zone(tzid) {
        if let Some(z) = iana(name) {
            return Some(z);
        }
    }
    let zone = zones
        .iter()
        .find(|z| z.first("TZID").is_some_and(|p| p.value.trim() == tzid))?;
    if let Some(loc) = zone.first("X-LIC-LOCATION") {
        if let Some(z) = iana(loc.value.trim()) {
            return Some(z);
        }
    }
    from_vtimezone(zone)
}

/// An offset value (`+0100`, `-053000`) in seconds east of UTC.
pub fn parse_offset(value: &str) -> Option<i32> {
    let value = value.trim();
    let (sign, digits) = match value.as_bytes().first()? {
        b'+' => (1, &value[1..]),
        b'-' => (-1, &value[1..]),
        _ => return None,
    };
    if !(digits.len() == 4 || digits.len() == 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = digits[0..2].parse().ok()?;
    let m: i32 = digits[2..4].parse().ok()?;
    let s: i32 = if digits.len() == 6 {
        digits[4..6].parse().ok()?
    } else {
        0
    };
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    Some(sign * (h * 3600 + m * 60 + s))
}

/// One observance (`STANDARD` / `DAYLIGHT`) of a `VTIMEZONE`.
struct Observance {
    dtstart: String,
    offset_to: i32,
    /// `Mm.w.d/time` when its rule is a POSIX-style yearly one.
    posix_rule: Option<String>,
}

fn observance(c: &Component) -> Option<Observance> {
    let dtstart = c.first("DTSTART")?.value.trim().to_owned();
    let offset_to = parse_offset(&c.first("TZOFFSETTO")?.value)?;
    let posix_rule = c
        .first("RRULE")
        .and_then(|r| posix_rule(&r.value, &dtstart));
    Some(Observance {
        dtstart,
        offset_to,
        posix_rule,
    })
}

/// `Mm.w.d/hh:mm:ss` of a yearly rule `FREQ=YEARLY;BYMONTH=m;BYDAY=nDD`
/// (or a second-week style `BYMONTHDAY` range with a `BYDAY`), with the
/// time of day of `dtstart`.
fn posix_rule(rule: &str, dtstart: &str) -> Option<String> {
    // Only ASCII is read: no slice below can fall inside a character.
    if !rule.is_ascii() || !dtstart.is_ascii() {
        return None;
    }
    let mut freq = None;
    let mut month = None;
    let mut byday = None;
    let mut monthdays: Option<Vec<i32>> = None;
    for part in rule.split(';') {
        let (k, v) = part.split_once('=')?;
        match k.trim().to_ascii_uppercase().as_str() {
            "FREQ" => freq = Some(v.trim().to_ascii_uppercase()),
            "BYMONTH" => month = v.trim().parse::<u8>().ok(),
            "BYDAY" => byday = Some(v.trim().to_ascii_uppercase()),
            "BYMONTHDAY" => {
                monthdays = Some(v.split(',').filter_map(|d| d.trim().parse().ok()).collect());
            }
            "UNTIL" | "COUNT" | "INTERVAL" | "WKST" => {}
            _ => return None,
        }
    }
    if freq.as_deref() != Some("YEARLY") {
        return None;
    }
    let month = month.filter(|m| (1..=12).contains(m))?;
    let byday = byday?;
    let (ordinal, day) = split_byday(&byday)?;
    let week = match (ordinal, monthdays) {
        (Some(n @ 1..=4), None) => n,
        (Some(-1), None) => 5,
        (None, Some(days)) if days.len() == 7 => {
            let first = *days.iter().min()?;
            match first {
                1 => 1,
                8 => 2,
                15 => 3,
                22 => 4,
                _ => return None,
            }
        }
        _ => return None,
    };
    let time = dtstart.split_once('T').map(|(_, t)| t)?;
    let digits = time.get(..6)?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(format!(
        "M{month}.{week}.{day}/{}:{}:{}",
        digits.get(0..2)?,
        digits.get(2..4)?,
        digits.get(4..6)?
    ))
}

/// `2SU` → `(Some(2), 0)`, `SU` → `(None, 0)` (POSIX weekday: Sunday 0).
fn split_byday(value: &str) -> Option<(Option<i32>, u8)> {
    let value = value.trim();
    if !value.is_ascii() || value.len() < 2 {
        return None;
    }
    let cut = value.len() - 2;
    let (num, wd) = (value.get(..cut)?, value.get(cut..)?);
    let day = match wd {
        "SU" => 0,
        "MO" => 1,
        "TU" => 2,
        "WE" => 3,
        "TH" => 4,
        "FR" => 5,
        "SA" => 6,
        _ => return None,
    };
    let ordinal = if num.is_empty() {
        None
    } else {
        Some(num.parse::<i32>().ok()?)
    };
    Some((ordinal, day))
}

/// A POSIX offset (`-1`, `+5:30`): hours west of UTC.
fn posix_offset(east: i32) -> String {
    let west = -east;
    let sign = if west < 0 { "-" } else { "+" };
    let a = west.unsigned_abs();
    let (h, m, s) = (a / 3600, (a / 60) % 60, a % 60);
    if s != 0 {
        format!("{sign}{h}:{m:02}:{s:02}")
    } else if m != 0 {
        format!("{sign}{h}:{m:02}")
    } else {
        format!("{sign}{h}")
    }
}

/// A zone from a `VTIMEZONE` alone: the latest `STANDARD` and `DAYLIGHT`
/// observances as a POSIX rule, or the standard offset when there is no
/// daylight rule WeMailIt can read.
fn from_vtimezone(zone: &Component) -> Option<ZoneSpec> {
    let latest = |name: &str| {
        zone.children
            .iter()
            .take(MAX_OBSERVANCES)
            .filter(|c| c.name == name)
            .filter_map(observance)
            .max_by(|a, b| a.dtstart.cmp(&b.dtstart))
    };
    let standard = latest("STANDARD");
    let daylight = latest("DAYLIGHT");
    match (standard, daylight) {
        (Some(std), Some(dst)) => {
            if let (Some(std_rule), Some(dst_rule)) = (&std.posix_rule, &dst.posix_rule) {
                let rule = format!(
                    "<STD>{}<DST>{},{dst_rule},{std_rule}",
                    posix_offset(std.offset_to),
                    posix_offset(dst.offset_to)
                );
                if TimeZone::posix(&rule).is_ok() {
                    return Some(ZoneSpec::Posix(rule));
                }
            }
            Some(ZoneSpec::Fixed(std.offset_to))
        }
        (Some(only), None) | (None, Some(only)) => Some(ZoneSpec::Fixed(only.offset_to)),
        (None, None) => None,
    }
}
