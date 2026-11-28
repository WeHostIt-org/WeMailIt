//! Civil dates as day numbers and local times as seconds, with the
//! conversions between a zone's local time and an instant (through
//! `jiff`). Day numbers count from 1970-01-01; only years 1 to 9999 are
//! accepted ([`MIN_YEAR`], [`MAX_YEAR`]). Nothing here panics.

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;

/// Earliest year read.
pub const MIN_YEAR: i32 = 1;
/// Latest year read.
pub const MAX_YEAR: i32 = 9999;
/// Seconds in a day.
pub const DAY: i64 = 86_400;

/// The day number of `y-m-d` (proleptic Gregorian), or `None` for a date
/// that does not exist or a year out of range.
pub fn days_from_civil(y: i32, m: u32, d: u32) -> Option<i64> {
    if !(MIN_YEAR..=MAX_YEAR).contains(&y) || !(1..=12).contains(&m) {
        return None;
    }
    if d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some(days_unchecked(y, m, d))
}

/// The day number of a valid `y-m-d` (Howard Hinnant's algorithm).
fn days_unchecked(y: i32, m: u32, d: u32) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` of day number `z`.
pub fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (
        i32::try_from(y).unwrap_or(MAX_YEAR),
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// Weekday of day number `z`: 0 Monday … 6 Sunday.
pub fn weekday(z: i64) -> u8 {
    // 1970-01-01 was a Thursday (3).
    u8::try_from((z + 3).rem_euclid(7)).unwrap_or(0)
}

/// Whether `y` is a leap year.
pub fn leap(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// Days of month `m` of year `y`.
pub fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap(y) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days of year `y`.
pub fn days_in_year(y: i32) -> u32 {
    if leap(y) {
        366
    } else {
        365
    }
}

/// `YYYY-MM-DD` of day number `z`.
pub fn date_text(z: i64) -> String {
    let (y, m, d) = civil_from_days(z);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The civil date-time of local seconds `local`.
fn civil(local: i64) -> Option<DateTime> {
    let days = local.div_euclid(DAY);
    let secs = local.rem_euclid(DAY);
    let (y, m, d) = civil_from_days(days);
    if !(MIN_YEAR..=MAX_YEAR).contains(&y) {
        return None;
    }
    DateTime::new(
        i16::try_from(y).ok()?,
        i8::try_from(m).ok()?,
        i8::try_from(d).ok()?,
        i8::try_from(secs / 3600).ok()?,
        i8::try_from((secs / 60) % 60).ok()?,
        i8::try_from(secs % 60).ok()?,
        0,
    )
    .ok()
}

/// The instant (Unix seconds) of local seconds `local` in `tz`: a time in
/// a gap is moved forward by the gap, a time in an overlap is the earlier
/// one (RFC 5545 3.3.5).
pub fn to_instant(local: i64, tz: &TimeZone) -> Option<i64> {
    let dt = civil(local)?;
    tz.to_ambiguous_timestamp(dt)
        .compatible()
        .ok()
        .map(Timestamp::as_second)
}

/// The local seconds in `tz` of instant `instant`.
pub fn to_local(instant: i64, tz: &TimeZone) -> Option<i64> {
    let ts = Timestamp::from_second(instant).ok()?;
    let dt = tz.to_datetime(ts);
    let days = days_from_civil(
        i32::from(dt.year()),
        u32::try_from(dt.month()).ok()?,
        u32::try_from(dt.day()).ok()?,
    )?;
    Some(
        days * DAY
            + i64::from(dt.hour()) * 3600
            + i64::from(dt.minute()) * 60
            + i64::from(dt.second()),
    )
}

/// A `DATE` (`20261125`) as a day number.
pub fn parse_date(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if b.len() != 8 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let y: i32 = text[0..4].parse().ok()?;
    let m: u32 = text[4..6].parse().ok()?;
    let d: u32 = text[6..8].parse().ok()?;
    days_from_civil(y, m, d)
}

/// A `DATE-TIME` (`20261125T104000`, `…Z`) as local seconds, and whether
/// it is in UTC. A leap second (60) is read as 59.
pub fn parse_date_time(text: &str) -> Option<(i64, bool)> {
    let (date, rest) = text.split_once(['T', 't'])?;
    let days = parse_date(date)?;
    let (time, utc) = match rest.strip_suffix(['Z', 'z']) {
        Some(t) => (t, true),
        None => (rest, false),
    };
    let b = time.as_bytes();
    if b.len() != 6 || !b.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let h: i64 = time[0..2].parse().ok()?;
    let mi: i64 = time[2..4].parse().ok()?;
    let s: i64 = time[4..6].parse().ok()?;
    if h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some((days * DAY + h * 3600 + mi * 60 + s.min(59), utc))
}

/// A `DURATION` (`P1D`, `-PT15M`, `P1W`): nominal days and exact seconds.
pub fn parse_duration(text: &str) -> Option<(i64, i64)> {
    let text = text.trim();
    let (neg, text) = match text.as_bytes().first()? {
        b'-' => (true, &text[1..]),
        b'+' => (false, &text[1..]),
        _ => (false, text),
    };
    let text = text.strip_prefix(['P', 'p'])?;
    let mut days = 0i64;
    let mut secs = 0i64;
    let mut in_time = false;
    let mut num = String::new();
    let mut any = false;
    for c in text.chars() {
        match c.to_ascii_uppercase() {
            '0'..='9' => {
                if num.len() >= 9 {
                    return None;
                }
                num.push(c);
            }
            'T' if !in_time && num.is_empty() => in_time = true,
            unit @ ('W' | 'D' | 'H' | 'M' | 'S') => {
                let n: i64 = num.parse().ok()?;
                num.clear();
                any = true;
                match (unit, in_time) {
                    ('W', false) => days += n * 7,
                    ('D', false) => days += n,
                    ('H', true) => secs += n * 3600,
                    ('M', true) => secs += n * 60,
                    ('S', true) => secs += n,
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    if !any || !num.is_empty() {
        return None;
    }
    // At most about 27 years: nothing longer is a real event.
    if days > 10_000 || secs > 10_000 * DAY {
        return None;
    }
    Some(if neg { (-days, -secs) } else { (days, secs) })
}
