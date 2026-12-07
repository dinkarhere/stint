//! Domain types and input validation shared by the store and the UI.

use chrono::{DateTime, Utc};

pub type ProjectId = i64;
pub type EntryId = i64;

pub const MAX_NAME_LEN: usize = 120;
pub const MAX_NOTES_LEN: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    /// The page in the Notion Projects database this project mirrors.
    pub notion_id: Option<String>,
    /// Inactive projects stay for history but aren't offered for new timers.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub project_id: ProjectId,
    pub project_name: String,
    pub task: String,
    pub started_at: DateTime<Utc>,
    /// `None` while the timer is running.
    pub ended_at: Option<DateTime<Utc>>,
    pub notes: String,
}

impl Entry {
    pub fn is_running(&self) -> bool {
        self.ended_at.is_none()
    }

    /// Elapsed seconds; a running entry is measured up to `now`.
    pub fn duration_secs(&self, now: DateTime<Utc>) -> i64 {
        let end = self.ended_at.unwrap_or(now);
        (end - self.started_at).num_seconds().max(0)
    }
}

/// Trims a project or task name and checks it is usable.
pub fn validate_name(kind: &str, raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(format!("{kind} name can't be empty."));
    }
    if name.chars().count() > MAX_NAME_LEN {
        return Err(format!(
            "{kind} name must be at most {MAX_NAME_LEN} characters."
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(format!(
            "{kind} name can't contain line breaks or control characters."
        ));
    }
    Ok(name.to_owned())
}

/// Normalises notes: trims surrounding whitespace and enforces a size cap.
pub fn validate_notes(raw: &str) -> Result<String, String> {
    let notes = raw.trim();
    if notes.len() > MAX_NOTES_LEN {
        return Err(format!("Notes are too long (max {MAX_NOTES_LEN} bytes)."));
    }
    Ok(notes.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_is_trimmed() {
        assert_eq!(validate_name("Task", "  Fix bug \t").unwrap(), "Fix bug");
    }

    #[test]
    fn rejects_empty_long_and_multiline_names() {
        assert!(validate_name("Task", "   ").is_err());
        assert!(validate_name("Task", &"x".repeat(MAX_NAME_LEN + 1)).is_err());
        assert!(validate_name("Task", "a\nb").is_err());
        assert!(validate_name("Task", &"é".repeat(MAX_NAME_LEN)).is_ok());
    }

    #[test]
    fn running_entry_duration_uses_now() {
        let start = DateTime::from_timestamp(1_000, 0).unwrap();
        let entry = Entry {
            id: 1,
            project_id: 1,
            project_name: "P".into(),
            task: "T".into(),
            started_at: start,
            ended_at: None,
            notes: String::new(),
        };
        assert_eq!(
            entry.duration_secs(DateTime::from_timestamp(1_090, 0).unwrap()),
            90
        );
        // Clock skew backwards never produces a negative duration.
        assert_eq!(
            entry.duration_secs(DateTime::from_timestamp(500, 0).unwrap()),
            0
        );
    }
}
