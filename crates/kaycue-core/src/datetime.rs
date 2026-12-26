//! Date and duration parsing in integer arithmetic, so results never depend on the platform.
//!
//! Datetimes are microseconds since 1970-01-01 UTC. Timespans are microseconds.
//! KQL has 100 ns ticks, but Postgres and MySQL stop at microseconds, so a literal
//! that needs finer precision is rejected instead of being rounded.

pub(crate) const MICROS_PER_SECOND: i64 = 1_000_000;
/// 0001-01-01, in microseconds since 1970-01-01.
pub(crate) const MIN_DATETIME: i64 = -62_135_596_800_000_000;
/// 9999-12-31T23:59:59.999999, in microseconds since 1970-01-01.
pub(crate) const MAX_DATETIME: i64 = 253_402_300_799_999_999;
const MICROS_PER_DAY: i64 = 86_400 * MICROS_PER_SECOND;

const TOO_PRECISE: &str =
    "This value is more precise than one microsecond, which the supported databases cannot store.";
const BAD_DATETIME: &str = "Expected a UTC datetime such as datetime(2024-01-31) or datetime(2024-01-31T10:30:00Z).";
const BAD_TIMESPAN: &str = "Expected a timespan such as timespan(1h) or timespan(1.02:30:00).";

/// Days since 1970-01-01 in the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Parses a run of exactly `min..=max` ASCII digits.
fn digits(s: &str, min: usize, max: usize) -> Option<i64> {
    if s.len() < min || s.len() > max || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Parses `HH:MM[:SS[.fffffff]]` into microseconds.
fn time_of_day(s: &str, bad: &'static str) -> Result<i64, &'static str> {
    let mut parts = s.split(':');
    let (h, m, sec) = (parts.next(), parts.next(), parts.next());
    if parts.next().is_some() {
        return Err(bad);
    }
    let h = h.and_then(|p| digits(p, 2, 2)).filter(|h| *h < 24).ok_or(bad)?;
    let m = m.and_then(|p| digits(p, 2, 2)).filter(|m| *m < 60).ok_or(bad)?;
    let (mut secs, mut micros) = (0, 0);
    if let Some(sec) = sec {
        let (whole, frac) = sec.split_once('.').map_or((sec, None), |(w, f)| (w, Some(f)));
        secs = digits(whole, 2, 2).filter(|s| *s < 60).ok_or(bad)?;
        if let Some(frac) = frac {
            digits(frac, 1, 7).ok_or(bad)?;
            let ticks: i64 = format!("{frac:0<7}").parse().map_err(|_| bad)?;
            if ticks % 10 != 0 {
                return Err(TOO_PRECISE);
            }
            micros = ticks / 10;
        }
    }
    Ok((h * 3600 + m * 60 + secs) * MICROS_PER_SECOND + micros)
}

pub(crate) fn parse_datetime(s: &str) -> Result<i64, &'static str> {
    let s = s.strip_suffix(['Z', 'z']).unwrap_or(s);
    let (date, time) = s.split_once(['T', 't', ' ']).map_or((s, None), |(d, t)| (d, Some(t)));
    let mut parts = date.split('-');
    let y = parts.next().and_then(|p| digits(p, 4, 4)).filter(|y| *y >= 1).ok_or(BAD_DATETIME)?;
    let m = parts.next().and_then(|p| digits(p, 2, 2)).filter(|m| (1..=12).contains(m)).ok_or(BAD_DATETIME)?;
    let d = parts
        .next()
        .and_then(|p| digits(p, 2, 2))
        .filter(|d| *d >= 1 && *d <= days_in_month(y, m))
        .ok_or(BAD_DATETIME)?;
    if parts.next().is_some() {
        return Err(BAD_DATETIME);
    }
    let time = time.map_or(Ok(0), |t| time_of_day(t, BAD_DATETIME))?;
    Ok(days_from_civil(y, m, d) * MICROS_PER_DAY + time)
}

/// Formats as `YYYY-MM-DD HH:MM:SS.ffffff`.
pub(crate) fn format_datetime(micros: i64) -> String {
    let (y, m, d) = civil_from_days(micros.div_euclid(MICROS_PER_DAY));
    let t = micros.rem_euclid(MICROS_PER_DAY);
    let s = t / MICROS_PER_SECOND;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{:06}", s / 3600, s / 60 % 60, s % 60, t % MICROS_PER_SECOND)
}

/// Ticks (100 ns) per unit suffix.
fn unit_ticks(unit: &str) -> Option<i128> {
    Some(match unit {
        "d" | "day" | "days" => 864_000_000_000,
        "h" | "hr" | "hrs" | "hour" | "hours" => 36_000_000_000,
        "m" | "min" | "minute" | "minutes" => 600_000_000,
        "s" | "sec" | "second" | "seconds" => 10_000_000,
        "ms" | "milli" | "millis" | "millisecond" | "milliseconds" => 10_000,
        "micro" | "micros" | "microsecond" | "microseconds" => 10,
        "tick" | "ticks" => 1,
        _ => return None,
    })
}

/// Parses a number and a unit, such as `1.5` and `h`. Returns `None` for an unknown unit.
pub(crate) fn parse_unit_literal(number: &str, unit: &str) -> Option<Result<i64, &'static str>> {
    let unit = unit_ticks(unit)?;
    let convert = || {
        let (whole, frac) = number.split_once('.').unwrap_or((number, ""));
        if frac.len() > 12 {
            return Err(TOO_PRECISE);
        }
        let mantissa: i128 = format!("{whole}{frac}").parse().map_err(|_| BAD_TIMESPAN)?;
        let divisor = 10_i128.pow(frac.len() as u32) * 10;
        let scaled = mantissa.checked_mul(unit).ok_or("This timespan is too large.")?;
        if scaled % divisor != 0 {
            return Err(TOO_PRECISE);
        }
        i64::try_from(scaled / divisor).ok().filter(|v| *v <= i64::MAX / 10).ok_or("This timespan is too large.")
    };
    Some(convert())
}

/// Parses the text inside `timespan(...)`.
pub(crate) fn parse_timespan(s: &str) -> Result<i64, &'static str> {
    let (negative, body) = s.strip_prefix('-').map_or((false, s), |b| (true, b));
    let split = body.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(body.len());
    let (number, unit) = body.split_at(split);
    let value = if !unit.is_empty() {
        if !number.starts_with(|c: char| c.is_ascii_digit()) {
            return Err(BAD_TIMESPAN);
        }
        parse_unit_literal(number, unit).unwrap_or(Err(BAD_TIMESPAN))?
    } else {
        // `d.hh:mm:ss.fff`: the day separator is a dot before the first colon.
        let colon = body.find(':').ok_or(BAD_TIMESPAN)?;
        let (days, time) = match body[..colon].split_once('.') {
            Some((d, _)) => (digits(d, 1, 6).ok_or(BAD_TIMESPAN)?, &body[d.len() + 1..]),
            None => (0, body),
        };
        days * MICROS_PER_DAY + time_of_day(time, BAD_TIMESPAN)?
    };
    Ok(if negative { -value } else { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datetimes_round_trip() {
        for s in [
            "0001-01-01 00:00:00.000000",
            "1969-12-31 23:59:59.999999",
            "2000-02-29 12:30:00.000001",
            "9999-12-31 23:59:59.999999",
        ] {
            assert_eq!(format_datetime(parse_datetime(s).unwrap()), s);
        }
        assert_eq!(parse_datetime("1970-01-02"), Ok(MICROS_PER_DAY));
        assert_eq!(parse_datetime("1970-01-01T00:00:01.5Z"), Ok(1_500_000));
    }

    #[test]
    fn invalid_datetimes_are_rejected() {
        for s in [
            "",
            "2023-02-29",
            "2024-13-01",
            "2024-1-1",
            "0000-01-01",
            "2024-01-01T24:00",
            "2024-01-01T1:00",
            "null",
            "2024-01-01-01",
        ] {
            assert!(parse_datetime(s).is_err(), "{s}");
        }
        assert_eq!(parse_datetime("2024-01-01T00:00:00.0000001"), Err(TOO_PRECISE));
    }

    #[test]
    fn timespans() {
        assert_eq!(parse_timespan("1.5h"), Ok(5_400 * MICROS_PER_SECOND));
        assert_eq!(parse_timespan("-1.02:03:04.5"), Ok(-(MICROS_PER_DAY + 7_384_500_000)));
        assert_eq!(parse_timespan("10ticks"), Ok(1));
        assert_eq!(parse_timespan("1tick"), Err(TOO_PRECISE));
        for s in ["", "h", "1x", "5", "99999999999d", "1.2.3h", "é:1"] {
            assert!(parse_timespan(s).is_err(), "{s}");
        }
    }
}
