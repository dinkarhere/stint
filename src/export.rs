//! Markdown produced by the Copy buttons. Plain CommonMark so it pastes
//! cleanly into Notion, Obsidian, Apple Notes, Slack, etc.

use std::fmt::{Display, Write};

use chrono::{DateTime, TimeZone, Utc};

use crate::model::Entry;
use crate::timefmt::format_duration;

const DAY_FORMAT: &str = "%a %-d %b %Y";

fn time_span<Tz: TimeZone>(entry: &Entry, tz: &Tz) -> String
where
    Tz::Offset: Display,
{
    let start = entry.started_at.with_timezone(tz);
    let Some(end) = entry.ended_at.map(|e| e.with_timezone(tz)) else {
        return format!("{} – now", start.format("%H:%M"));
    };
    let days = (end.date_naive() - start.date_naive()).num_days();
    let suffix = if days > 0 {
        format!(" (+{days}d)")
    } else {
        String::new()
    };
    format!(
        "{} – {}{suffix}",
        start.format("%H:%M"),
        end.format("%H:%M")
    )
}

/// One entry as a Markdown section.
pub fn entry_markdown<Tz: TimeZone>(entry: &Entry, tz: &Tz, now: DateTime<Utc>) -> String
where
    Tz::Offset: Display,
{
    let mut out = format!(
        "### {}\n**Project:** {} · **Date:** {} · **Time:** {} · **Duration:** {}\n",
        entry.task,
        entry.project_name,
        entry.started_at.with_timezone(tz).format(DAY_FORMAT),
        time_span(entry, tz),
        format_duration(entry.duration_secs(now)),
    );
    let notes = entry.notes.trim();
    if !notes.is_empty() {
        let _ = write!(out, "\n{notes}\n");
    }
    out
}

/// A whole day: heading with the total, then each entry oldest-first.
pub fn day_markdown<Tz: TimeZone>(entries: &[&Entry], tz: &Tz, now: DateTime<Utc>) -> String
where
    Tz::Offset: Display,
{
    let Some(first) = entries.first() else {
        return String::new();
    };
    let total: i64 = entries.iter().map(|e| e.duration_secs(now)).sum();
    let mut out = format!(
        "## {} — {}\n",
        first.started_at.with_timezone(tz).format(DAY_FORMAT),
        format_duration(total)
    );
    let mut sorted = entries.to_vec();
    sorted.sort_by_key(|e| e.started_at);
    for e in sorted {
        out.push('\n');
        out.push_str(&entry_markdown(e, tz, now));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn at(rfc: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(rfc).unwrap().to_utc()
    }

    fn entry(task: &str, start: &str, end: Option<&str>, notes: &str) -> Entry {
        Entry {
            id: 1,
            project_id: 1,
            project_name: "Acme".into(),
            task: task.into(),
            started_at: at(start),
            ended_at: end.map(at),
            notes: notes.into(),
        }
    }

    #[test]
    fn single_entry_with_notes() {
        let e = entry(
            "Write spec",
            "2026-12-05T09:00:00Z",
            Some("2026-12-05T10:30:00Z"),
            "  - drafted API\n- **reviewed** schema\n\n",
        );
        let md = entry_markdown(&e, &Utc, at("2026-12-05T12:00:00Z"));
        assert_eq!(
            md,
            "### Write spec\n\
             **Project:** Acme · **Date:** Sat 5 Dec 2026 · **Time:** 09:00 – 10:30 · **Duration:** 1h 30m\n\
             \n- drafted API\n- **reviewed** schema\n"
        );
    }

    #[test]
    fn running_and_overnight_spans() {
        let tz = FixedOffset::east_opt(0).unwrap();
        let running = entry("T", "2026-12-05T09:00:00Z", None, "");
        let md = entry_markdown(&running, &tz, at("2026-12-05T09:45:00Z"));
        assert!(md.contains("09:00 – now"));
        assert!(md.contains("45m"));
        assert!(
            md.ends_with("45m\n"),
            "no notes section when notes are empty"
        );

        let overnight = entry(
            "T",
            "2026-12-05T23:00:00Z",
            Some("2026-12-06T01:00:00Z"),
            "",
        );
        assert!(
            entry_markdown(&overnight, &tz, at("2026-12-07T00:00:00Z"))
                .contains("23:00 – 01:00 (+1d)")
        );
    }

    #[test]
    fn day_summary_totals_and_orders() {
        let a = entry(
            "Later",
            "2026-12-05T14:00:00Z",
            Some("2026-12-05T15:00:00Z"),
            "",
        );
        let b = entry(
            "Earlier",
            "2026-12-05T09:00:00Z",
            Some("2026-12-05T09:30:00Z"),
            "",
        );
        let md = day_markdown(&[&a, &b], &Utc, at("2026-12-06T00:00:00Z"));
        assert!(md.starts_with("## Sat 5 Dec 2026 — 1h 30m\n"));
        assert!(md.find("Earlier").unwrap() < md.find("Later").unwrap());
        assert_eq!(day_markdown(&[], &Utc, at("2026-12-06T00:00:00Z")), "");
    }
}
