//! What Claude Code writes down about itself.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde_json::Value;

/// One is less than a kilobyte.
const LONGEST: u64 = 1 << 16;
/// The start of a process is known less exactly than the time of a file.
const UNSURE: Duration = Duration::from_secs(2);

fn is_name(id: &str) -> bool {
    id.len() <= 64 && !id.starts_with('-') && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The conversation a Claude Code that runs is in, from the note it keeps in its folder for as long as it does. None when
/// it could not go on, because nothing has been said in it. `known` is one that could. One that was killed leaves its note
/// behind, and numbers of processes are used again.
pub(crate) fn conversation(folder: &Path, pid: u32, began: SystemTime, known: Option<&str>) -> Option<String> {
    let mut note = String::new();
    let file = std::fs::File::open(folder.join(format!("sessions/{pid}.json"))).ok()?;
    let is_new = file.metadata().and_then(|file| file.modified()).is_ok_and(|written| written + UNSURE >= began);
    if !is_new {
        return None;
    }
    file.take(LONGEST).read_to_string(&mut note).ok()?;
    let note: Value = serde_json::from_str(&note).ok()?;
    let is_own = note.get("pid").and_then(Value::as_u64) == Some(u64::from(pid));
    let is_shown = note.get("kind").is_none_or(|kind| kind == "interactive");
    // It becomes a part of a path here, and an argument later.
    let id = note.get("sessionId").and_then(Value::as_str).filter(|id| is_own && is_shown && is_name(id))?;
    let is_stored = || {
        let projects = std::fs::read_dir(folder.join("projects")).into_iter().flatten().flatten();
        projects.map(|project| project.path().join(format!("{id}.jsonl"))).any(|stored| stored.is_file())
    };
    (known == Some(id) || is_stored()).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[rstest]
    #[case::it_talks_in_one(json!({"pid": 7, "sessionId": "talk-1", "kind": "interactive"}), None, Some("talk-1"))]
    #[case::older_version(json!({"pid": 7, "sessionId": "talk-1"}), None, Some("talk-1"))]
    #[case::nothing_was_said_yet(json!({"pid": 7, "sessionId": "talk-2", "kind": "interactive"}), None, None)]
    #[case::known_already(json!({"pid": 7, "sessionId": "talk-2"}), Some("talk-2"), Some("talk-2"))]
    #[case::note_of_another(json!({"pid": 8, "sessionId": "talk-1"}), None, None)]
    #[case::nobody_sees_it(json!({"pid": 7, "sessionId": "talk-1", "kind": "background"}), None, None)]
    #[case::path(json!({"pid": 7, "sessionId": "../shop/talk-1"}), None, None)]
    #[case::option(json!({"pid": 7, "sessionId": "--help"}), Some("--help"), None)]
    #[case::something_else(json!([1]), None, None)]
    fn given_note_of_claude_when_reading_then_only_a_conversation_that_can_go_on_counts(
        #[case] note: Value,
        #[case] known: Option<&str>,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("sessions")).unwrap();
        std::fs::create_dir_all(folder.path().join("projects/shop")).unwrap();
        std::fs::write(folder.path().join("projects/shop/talk-1.jsonl"), "{}\n").unwrap();
        std::fs::write(folder.path().join("sessions/7.json"), note.to_string()).unwrap();

        // When
        let found = conversation(folder.path(), 7, SystemTime::now(), known);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[test]
    fn given_note_of_a_claude_that_was_killed_when_another_has_its_number_then_its_conversation_is_not_taken() {
        // Given
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("sessions")).unwrap();
        std::fs::write(folder.path().join("sessions/7.json"), r#"{"pid": 7, "sessionId": "talk-1"}"#).unwrap();
        let began = SystemTime::now() + Duration::from_secs(60);

        // When
        let found = conversation(folder.path(), 7, began, Some("talk-1"));

        // Then
        assert_eq!(found, None);
    }
}
