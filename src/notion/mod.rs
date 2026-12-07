//! Logs finished sessions to Notion and mirrors the Notion project list.
//!
//! Local SQLite stays the source of truth: every change bumps an entry's
//! revision, and a background worker pushes unsynced revisions to Notion,
//! retrying until they land. So nothing is lost while offline, and the UI
//! never waits on the network.

mod api;
mod sync;
pub mod token;

use chrono::{DateTime, SecondsFormat, TimeZone};
use serde_json::{Value, json};

use crate::model::{Entry, MAX_NAME_LEN};

pub use sync::{NotionSync, SyncStatus};

/// The "Projects" database (data source) in Dinkar's workspace.
pub const PROJECTS_DATA_SOURCE: &str = "2cc3edf3-128f-81eb-8c6f-000b64d43c50";
/// The "Time Log" database (data source) each session is written to.
pub const TIME_LOG_DATA_SOURCE: &str = "42f3edf3-128f-8119-81b7-000bde0b2bec";
/// Project statuses that can be timed.
pub const TRACKED_STATUSES: [&str; 2] = ["Active", "Recurring"];

/// Notion caps one rich-text object at 2000 characters and a property at 100 objects.
const TEXT_CHUNK_CHARS: usize = 2000;
const MAX_TEXT_CHUNKS: usize = 100;

/// A row of the Notion Projects database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProject {
    pub notion_id: String,
    pub name: String,
}

/// One finished entry whose latest revision needs to reach Notion.
#[derive(Debug, Clone)]
pub struct EntryJob {
    pub entry: Entry,
    pub rev: i64,
    /// The entry's Time Log page, once it has been created.
    pub page_id: Option<String>,
    /// The Notion page of the entry's project, if it mirrors one.
    pub project_page_id: Option<String>,
}

/// Time Log properties for an entry. Times are written with the local
/// offset so Notion shows them in the user's time zone.
pub fn entry_properties<Tz: TimeZone>(job: &EntryJob, tz: &Tz) -> Value {
    let e = &job.entry;
    let end = e.ended_at.unwrap_or(e.started_at);
    let iso = |t: DateTime<chrono::Utc>| {
        t.with_timezone(tz)
            .to_rfc3339_opts(SecondsFormat::Secs, false)
    };
    let relation: Vec<Value> = job
        .project_page_id
        .iter()
        .map(|id| json!({ "id": id }))
        .collect();
    json!({
        "Task": { "title": rich_text(&e.task) },
        "Project": { "relation": relation },
        "Date": { "date": { "start": iso(e.started_at), "end": iso(end) } },
        "Hours": { "number": hours(e.duration_secs(end)) },
        "Notes": { "rich_text": rich_text(&e.notes) },
        "Source": { "select": { "name": "STINT" } },
    })
}

/// Seconds as hours, rounded to 2 decimals (36 s steps).
fn hours(secs: i64) -> f64 {
    (secs as f64 / 36.0).round() / 100.0
}

/// Text split into Notion-sized rich-text objects; anything past the cap is dropped.
fn rich_text(text: &str) -> Vec<Value> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(TEXT_CHUNK_CHARS)
        .take(MAX_TEXT_CHUNKS)
        .map(|c| json!({ "type": "text", "text": { "content": c.iter().collect::<String>() } }))
        .collect()
}

/// Query filter: projects whose Status is one of [`TRACKED_STATUSES`].
fn projects_filter() -> Value {
    let any: Vec<Value> = TRACKED_STATUSES
        .iter()
        .map(|s| json!({ "property": "Status", "status": { "equals": s } }))
        .collect();
    json!({ "or": any })
}

/// Reads a page from a query result. Uses whichever property is the title,
/// so renaming the "Name" column in Notion doesn't break anything.
fn parse_project(page: &Value) -> Option<RemoteProject> {
    let id = page.get("id")?.as_str()?.to_owned();
    let title = page
        .get("properties")?
        .as_object()?
        .values()
        .find(|p| p.get("type").and_then(Value::as_str) == Some("title"))?
        .get("title")?
        .as_array()?
        .iter()
        .filter_map(|t| t.get("plain_text").and_then(Value::as_str))
        .collect::<String>();
    Some(RemoteProject {
        notion_id: id,
        name: clean_project_name(&title),
    })
}

/// Makes a Notion title acceptable as a local project name
/// (see [`crate::model::validate_name`]): one line, trimmed, length-capped.
fn clean_project_name(raw: &str) -> String {
    let one_line: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let name: String = one_line.trim().chars().take(MAX_NAME_LEN).collect();
    let name = name.trim_end();
    if name.is_empty() {
        "Untitled".to_owned()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, Utc};

    fn job(notes: &str, project: Option<&str>) -> EntryJob {
        EntryJob {
            entry: Entry {
                id: 7,
                project_id: 1,
                project_name: "Acme".into(),
                task: "Write spec".into(),
                started_at: DateTime::from_timestamp(1_000_000, 0).unwrap(),
                ended_at: Some(DateTime::from_timestamp(1_000_000 + 2_820, 0).unwrap()),
                notes: notes.into(),
            },
            rev: 1,
            page_id: None,
            project_page_id: project.map(str::to_owned),
        }
    }

    #[test]
    fn properties_cover_time_log_columns() {
        let ist = FixedOffset::east_opt(5 * 3600 + 1800).unwrap();
        let p = entry_properties(&job("- done", Some("proj-1")), &ist);
        assert_eq!(p["Task"]["title"][0]["text"]["content"], "Write spec");
        assert_eq!(p["Project"]["relation"][0]["id"], "proj-1");
        assert_eq!(p["Date"]["date"]["start"], "1970-01-12T19:16:40+05:30");
        assert_eq!(p["Date"]["date"]["end"], "1970-01-12T20:03:40+05:30");
        assert_eq!(p["Hours"]["number"], 0.78);
        assert_eq!(p["Notes"]["rich_text"][0]["text"]["content"], "- done");
        assert_eq!(p["Source"]["select"]["name"], "STINT");
    }

    #[test]
    fn local_only_project_sends_empty_relation_and_notes() {
        let p = entry_properties(&job("", None), &Utc);
        assert_eq!(p["Project"]["relation"], json!([]));
        assert_eq!(p["Notes"]["rich_text"], json!([]));
    }

    #[test]
    fn long_text_is_chunked_on_char_boundaries() {
        let text = "é".repeat(TEXT_CHUNK_CHARS * 2 + 5);
        let chunks = rich_text(&text);
        assert_eq!(chunks.len(), 3);
        assert_eq!(
            chunks[2]["text"]["content"]
                .as_str()
                .unwrap()
                .chars()
                .count(),
            5
        );
        let huge = "x".repeat(TEXT_CHUNK_CHARS * (MAX_TEXT_CHUNKS + 3));
        assert_eq!(rich_text(&huge).len(), MAX_TEXT_CHUNKS);
    }

    #[test]
    fn hours_round_to_two_decimals() {
        assert_eq!(hours(3600), 1.0);
        assert_eq!(hours(5400), 1.5);
        assert_eq!(hours(20), 0.01);
        assert_eq!(hours(0), 0.0);
    }

    #[test]
    fn parses_project_title_whatever_the_column_is_called() {
        let page = json!({
            "id": "abc",
            "properties": {
                "Status": { "type": "status", "status": { "name": "Active" } },
                "Project name": { "type": "title", "title": [
                    { "plain_text": "Joe's " }, { "plain_text": "Condo\nSite" }
                ]}
            }
        });
        assert_eq!(
            parse_project(&page),
            Some(RemoteProject {
                notion_id: "abc".into(),
                name: "Joe's Condo Site".into()
            })
        );
        assert_eq!(parse_project(&json!({ "id": "x" })), None);
    }

    #[test]
    fn project_names_are_made_valid() {
        assert_eq!(clean_project_name("   "), "Untitled");
        assert_eq!(
            clean_project_name(&"a".repeat(MAX_NAME_LEN + 10)).len(),
            MAX_NAME_LEN
        );
        assert!(crate::model::validate_name("Project", &clean_project_name("a\tb\nc")).is_ok());
    }

    #[test]
    fn filter_matches_tracked_statuses() {
        let f = projects_filter();
        assert_eq!(f["or"][0]["status"]["equals"], "Active");
        assert_eq!(f["or"][1]["status"]["equals"], "Recurring");
    }
}
