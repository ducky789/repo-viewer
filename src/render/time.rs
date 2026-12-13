//! Date/time formatting in the configured time zone.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// `YYYY-MM-DD HH:MM` (SPEC §8.1).
pub fn minute(ts: Timestamp, tz: &TimeZone) -> String {
    ts.to_zoned_datetime(tz.clone())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

/// `YYYY-MM-DD HH:MM:SS +09:00`.
pub fn full(ts: Timestamp, tz: &TimeZone) -> String {
    ts.to_zoned_datetime(tz.clone())
        .strftime("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let ts: Timestamp = "2026-11-23T06:30:05Z".parse().unwrap();
        let tz = TimeZone::fixed(jiff::tz::offset(9));
        assert_eq!(minute(ts, &tz), "2026-11-23 15:30");
        assert_eq!(full(ts, &tz), "2026-11-23 15:30:05 +09:00");
    }
}
