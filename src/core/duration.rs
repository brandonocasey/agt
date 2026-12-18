//! The one way every timeout, interval and gap flag reads a length of time.

use std::time::Duration;

use super::process::MAX_WAIT_SECS;

/// Reads `90s`, `5m`, `1h` or a plain number of seconds; the number may have a fraction.
/// A plain number counts `bare_unit` seconds, so `--gap 5` can stay minutes.
fn parse_in(text: &str, bare_unit: f64) -> Result<Duration, String> {
    let trimmed = text.trim();
    let (number, unit) = match trimmed.chars().last() {
        Some('s') => (&trimmed[..trimmed.len() - 1], 1.0),
        Some('m') => (&trimmed[..trimmed.len() - 1], 60.0),
        Some('h') => (&trimmed[..trimmed.len() - 1], 3600.0),
        _ => (trimmed, bare_unit),
    };
    let expected = || format!("expected a length of time such as 90s, 5m, 1h or 30, got `{text}`");
    let seconds = number.parse::<f64>().map_err(|_| expected())? * unit;
    let duration = Duration::try_from_secs_f64(seconds).map_err(|_| expected())?;
    if duration > Duration::from_secs(MAX_WAIT_SECS) {
        return Err(format!("must not exceed one year, got `{text}`"));
    }
    Ok(duration)
}

/// A length of time for a `value_parser`: `90s`, `5m`, `1h` or plain seconds.
pub fn parse(text: &str) -> Result<Duration, String> {
    parse_in(text, 1.0)
}

/// Like [`parse`], but longer than zero.
pub fn parse_positive(text: &str) -> Result<Duration, String> {
    let duration = parse(text)?;
    if duration.is_zero() {
        return Err("must be greater than 0".to_owned());
    }
    Ok(duration)
}

/// Like [`parse`], but a plain number counts minutes.
pub fn parse_minutes(text: &str) -> Result<Duration, String> {
    parse_in(text, 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_suffixes_plain_seconds_and_fractions() {
        let cases = [
            ("90s", 90.0),
            ("5m", 300.0),
            ("1h", 3600.0),
            ("30", 30.0),
            ("0.5", 0.5),
            ("1.5m", 90.0),
            (" 2s ", 2.0),
        ];
        for (text, seconds) in cases {
            assert_eq!(parse(text).unwrap().as_secs_f64(), seconds, "{text}");
        }
        assert_eq!(parse_minutes("5").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_minutes("30s").unwrap(), Duration::from_secs(30));
    }

    #[test]
    fn refuses_what_is_not_a_length_of_time() {
        for text in [
            "",
            "s",
            "m5",
            "-1",
            "5d",
            "1e400",
            "nan",
            "inf",
            "5 m",
            "99999999999",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
        assert!(parse_positive("0").is_err());
        assert!(parse_positive("0s").is_err());
        assert!(parse_positive("1s").is_ok());
    }
}
