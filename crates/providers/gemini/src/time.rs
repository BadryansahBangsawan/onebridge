//! RFC 3339 to Unix milliseconds, for quota reset times. No chrono dependency: the only
//! shapes Google sends are `YYYY-MM-DDTHH:MM:SS[.fff]Z` and a numeric offset.

/// Parses `2026-12-07T12:00:00Z`, `2026-12-07T12:00:00.123Z`, or `+07:00` offsets.
/// Returns `None` for anything else, so a malformed reset never becomes a wrong countdown.
pub fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.len() < 20 {
        return None;
    }
    let (date, rest) = raw.split_once('T')?;
    let (time, zone) = split_zone(rest)?;
    let mut date_parts = date.split('-');
    let year = date_parts.next()?.parse::<i32>().ok()?;
    let month = date_parts.next()?.parse::<u32>().ok()?;
    let day = date_parts.next()?.parse::<u32>().ok()?;
    let mut clock = time.split(':');
    let hour = clock.next()?.parse::<u32>().ok()?;
    let minute = clock.next()?.parse::<u32>().ok()?;
    let sec_part = clock.next()?;
    let (second, millis) = match sec_part.split_once('.') {
        Some((seconds, fraction)) => {
            let seconds = seconds.parse::<u32>().ok()?;
            let mut fraction = fraction.to_string();
            fraction.truncate(3);
            while fraction.len() < 3 {
                fraction.push('0');
            }
            (seconds, fraction.parse::<i64>().ok()?)
        }
        None => (sec_part.parse::<u32>().ok()?, 0),
    };
    let offset = zone_offset_seconds(zone)?;
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour as i64 * 3_600 + minute as i64 * 60 + second as i64 - offset;
    Some(seconds * 1000 + millis)
}

fn split_zone(rest: &str) -> Option<(&str, &str)> {
    if let Some(time) = rest.strip_suffix('Z') {
        return Some((time, "Z"));
    }
    if let Some(index) = rest.rfind('+') {
        return Some((&rest[..index], &rest[index..]));
    }
    if let Some(index) = rest.rfind('-') {
        return Some((&rest[..index], &rest[index..]));
    }
    None
}

fn zone_offset_seconds(zone: &str) -> Option<i64> {
    if zone == "Z" {
        return Some(0);
    }
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    let body = zone.trim_start_matches(['+', '-']);
    let (hours, minutes) = body.split_once(':')?;
    let hours = hours.parse::<i64>().ok()?;
    let minutes = minutes.parse::<i64>().ok()?;
    Some(sign * (hours * 3_600 + minutes * 60))
}

fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year } as i64;
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month = month as i64;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_shapes_google_sends() {
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2026-12-07T12:00:00Z"),
            Some(1_796_644_800_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-12-07T12:00:00.5Z"),
            Some(1_796_644_800_500)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-12-07T19:00:00+07:00"),
            Some(1_796_644_800_000)
        );
        assert_eq!(parse_rfc3339_ms("not a date"), None);
        assert_eq!(parse_rfc3339_ms("2026-12-07 12:00:00"), None);
    }
}
