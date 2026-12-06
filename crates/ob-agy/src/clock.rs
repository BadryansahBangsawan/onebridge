//! Minimal clock and RFC3339 helpers. The old tool used JavaScript `Date`; we do
//! not need a calendar dependency for the handful of UTC timestamps it prints.

use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> i64;
}

/// Wall clock used by the binary.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        now_ms()
    }
}

pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(delta) => i64::try_from(delta.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ`, the shape `Date#toISOString` produces.
pub fn iso_from_ms(ms: i64) -> String {
    let (days, rem_ms) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (year, month, day) = civil_from_days(days);
    let secs = rem_ms / 1000;
    let millis = rem_ms % 1000;
    let (hour, minute, second) = (secs / 3600, (secs / 60) % 60, secs % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Parses RFC3339 timestamps with `Z` or a numeric offset, with optional fractions.
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, rest) = text.split_once('T').or_else(|| text.split_once(' '))?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    if date_parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let (time, offset_secs) = if let Some(time) = rest.strip_suffix('Z') {
        (time, 0)
    } else if let Some(time) = rest.strip_suffix('z') {
        (time, 0)
    } else {
        let mut idx = None;
        for (i, ch) in rest.char_indices().rev() {
            if i > 0 && (ch == '+' || ch == '-') {
                idx = Some(i);
                break;
            }
        }
        let i = idx?;
        let (time, zone) = rest.split_at(i);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let mut zone_parts = zone[1..].split(':');
        let hours: i64 = zone_parts.next()?.parse().ok()?;
        let minutes: i64 = zone_parts.next().unwrap_or("0").parse().ok()?;
        if zone_parts.next().is_some() || hours > 23 || minutes > 59 {
            return None;
        }
        (time, sign * (hours * 3600 + minutes * 60))
    };

    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let seconds_field = time_parts.next()?;
    if time_parts.next().is_some() {
        return None;
    }
    let (second_text, fraction_ms) = match seconds_field.split_once('.') {
        Some((secs, frac)) => {
            let digits: String = frac.chars().take(3).collect();
            let ms: i64 = format!("{digits:0<3}").parse().ok()?;
            (secs, ms)
        }
        None => (seconds_field, 0),
    };
    let second: i64 = second_text.parse().ok()?;
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(((days * 86_400 + hour * 3600 + minute * 60 + second) - offset_secs) * 1000 + fraction_ms)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_utc_instants() {
        let ms = parse_rfc3339_ms("2026-12-05T12:00:00.123Z").expect("timestamp");
        assert_eq!(iso_from_ms(ms), "2026-12-05T12:00:00.123Z");
    }

    #[test]
    fn parses_offsets() {
        assert_eq!(
            parse_rfc3339_ms("2026-12-05T19:00:00+07:00"),
            parse_rfc3339_ms("2026-12-05T12:00:00Z")
        );
        assert_eq!(parse_rfc3339_ms("not a date"), None);
    }
}
