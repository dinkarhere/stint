//! Formatting durations and parsing user-entered local dates/times.

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

pub const DATE_FORMAT: &str = "%Y-%m-%d";
pub const TIME_FORMAT: &str = "%H:%M";

/// Compact human duration, e.g. `2h 05m`, `45m`.
pub fn format_duration(secs: i64) -> String {
    let mins = secs.max(0) / 60;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m}m"),
        (h, m) => format!("{h}h {m:02}m"),
    }
}

/// Running-clock style, e.g. `1:02:03`.
pub fn format_clock(secs: i64) -> String {
    let s = secs.max(0);
    format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

fn parse_date(label: &str, raw: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(raw.trim(), DATE_FORMAT)
        .map_err(|_| format!("{label} must look like 2026-12-05."))
}

fn parse_time(label: &str, raw: &str) -> Result<NaiveTime, String> {
    NaiveTime::parse_from_str(raw.trim(), TIME_FORMAT)
        .map_err(|_| format!("{label} must look like 09:30 (24-hour)."))
}

fn to_utc<Tz: TimeZone>(
    tz: &Tz,
    label: &str,
    local: NaiveDateTime,
) -> Result<DateTime<Utc>, String> {
    // `single()` is None inside a DST gap or overlap; refuse rather than guess.
    tz.from_local_datetime(&local)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
        .ok_or_else(|| format!("{label} falls on a daylight-saving change; pick another minute."))
}

/// Raw text from the entry form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeText {
    pub start_date: String,
    pub start_time: String,
    pub end_date: String,
    pub end_time: String,
}

impl RangeText {
    pub fn from_range<Tz: TimeZone>(tz: &Tz, start: DateTime<Utc>, end: DateTime<Utc>) -> Self
    where
        Tz::Offset: std::fmt::Display,
    {
        let (s, e) = (start.with_timezone(tz), end.with_timezone(tz));
        Self {
            start_date: s.format(DATE_FORMAT).to_string(),
            start_time: s.format(TIME_FORMAT).to_string(),
            end_date: e.format(DATE_FORMAT).to_string(),
            end_time: e.format(TIME_FORMAT).to_string(),
        }
    }

    /// Validates and converts to a UTC range. The entry must end after it
    /// starts and must not end in the future.
    pub fn parse<Tz: TimeZone>(
        &self,
        tz: &Tz,
        now: DateTime<Utc>,
    ) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
        let start_date = parse_date("Start date", &self.start_date)?;
        let start_time = parse_time("Start time", &self.start_time)?;
        let end_date = parse_date("End date", &self.end_date)?;
        let end_time = parse_time("End time", &self.end_time)?;

        let start = to_utc(tz, "Start", start_date.and_time(start_time))?;
        let end = to_utc(tz, "End", end_date.and_time(end_time))?;

        if end <= start {
            return Err(
                "End must be after start. For overnight work, set the end date to the next day."
                    .into(),
            );
        }
        // Allow up to a minute of slack: times are entered at minute precision.
        if end > now + chrono::Duration::minutes(1) {
            return Err("An entry can't end in the future.".into());
        }
        Ok((start, end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn ist() -> FixedOffset {
        FixedOffset::east_opt(5 * 3600 + 1800).unwrap()
    }

    fn text(sd: &str, st: &str, ed: &str, et: &str) -> RangeText {
        RangeText {
            start_date: sd.into(),
            start_time: st.into(),
            end_date: ed.into(),
            end_time: et.into(),
        }
    }

    fn far_future() -> DateTime<Utc> {
        DateTime::from_timestamp(4_000_000_000, 0).unwrap()
    }

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0m");
        assert_eq!(format_duration(59), "0m");
        assert_eq!(format_duration(45 * 60), "45m");
        assert_eq!(format_duration(2 * 3600 + 5 * 60 + 30), "2h 05m");
        assert_eq!(format_duration(-10), "0m");
        assert_eq!(format_clock(3723), "1:02:03");
    }

    #[test]
    fn parses_local_range_into_utc() {
        let (s, e) = text("2026-12-05", "9:30", "2026-12-05", "11:00")
            .parse(&ist(), far_future())
            .unwrap();
        assert_eq!(s.to_rfc3339(), "2026-12-05T04:00:00+00:00");
        assert_eq!((e - s).num_minutes(), 90);
    }

    #[test]
    fn overnight_needs_explicit_end_date() {
        let same_day = text("2026-12-05", "23:00", "2026-12-05", "01:00");
        assert!(same_day.parse(&ist(), far_future()).is_err());
        let next_day = text("2026-12-05", "23:00", "2026-12-06", "01:00");
        let (s, e) = next_day.parse(&ist(), far_future()).unwrap();
        assert_eq!((e - s).num_hours(), 2);
    }

    #[test]
    fn rejects_bad_input() {
        let now = far_future();
        assert!(
            text("05/12/2026", "09:00", "2026-12-05", "10:00")
                .parse(&ist(), now)
                .is_err()
        );
        assert!(
            text("2026-12-05", "9am", "2026-12-05", "10:00")
                .parse(&ist(), now)
                .is_err()
        );
        assert!(
            text("2026-02-30", "09:00", "2026-02-30", "10:00")
                .parse(&ist(), now)
                .is_err()
        );
        assert!(
            text("2026-12-05", "10:00", "2026-12-05", "10:00")
                .parse(&ist(), now)
                .is_err()
        );
    }

    #[test]
    fn rejects_future_end() {
        let now = DateTime::parse_from_rfc3339("2026-12-05T05:00:00Z")
            .unwrap()
            .to_utc();
        // 10:30 IST == 05:00 UTC: allowed. 11:00 IST: in the future.
        assert!(
            text("2026-12-05", "09:00", "2026-12-05", "10:30")
                .parse(&ist(), now)
                .is_ok()
        );
        assert!(
            text("2026-12-05", "09:00", "2026-12-05", "11:00")
                .parse(&ist(), now)
                .is_err()
        );
    }

    #[test]
    fn round_trips_through_text() {
        let start = DateTime::parse_from_rfc3339("2026-12-05T18:00:00Z")
            .unwrap()
            .to_utc();
        let end = start + chrono::Duration::hours(3);
        let t = RangeText::from_range(&ist(), start, end);
        assert_eq!(t, text("2026-12-05", "23:30", "2026-12-06", "02:30"));
        assert_eq!(t.parse(&ist(), far_future()).unwrap(), (start, end));
    }
}
