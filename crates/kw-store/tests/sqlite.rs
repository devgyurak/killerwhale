use std::path::Path;

use kw_app::ports::{Change, Store, StoreError};
use kw_core::moving::rebased;
use kw_store::SqliteStore;

fn put(id: &str, json: &str) -> Change {
    Change::Put { kind: "project", id: id.into(), json: json.into() }
}

#[test]
fn given_saved_documents_when_reopening_then_latest_values_are_read() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.db");
    let store = SqliteStore::open(&file).unwrap();
    store.commit(&[put("a", "1"), put("b", "2")]).unwrap();
    store.commit(&[put("a", "3"), Change::Delete { kind: "project", id: "b".into() }]).unwrap();
    drop(store);

    // When
    let reopened = SqliteStore::open(&file).unwrap();

    // Then
    assert_eq!(reopened.load("project").unwrap(), [("a".to_owned(), "3".to_owned())]);
    assert_eq!(reopened.load("workspace").unwrap(), []);
}

#[test]
fn given_file_from_newer_version_when_opening_then_it_is_left_alone() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.db");
    let newer = rusqlite::Connection::open(&file).unwrap();
    newer.pragma_update(None, "user_version", 99).unwrap();
    drop(newer);

    // When
    let result = SqliteStore::open(&file);

    // Then
    assert!(matches!(result, Err(StoreError::TooNew { found: 99, supported: 1 })));
}

#[test]
fn given_documents_of_several_kinds_when_the_data_folder_is_moved_then_only_paths_in_it_change() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let store = SqliteStore::open(&dir.path().join("state.db")).unwrap();
    let session = Change::Put { kind: "session", id: "s".into(), json: r#"{"cwd":"/h/.old/worktrees/w"}"#.into() };
    let mail = r#"{"body":"/h/.old/worktrees/w was the place"}"#;
    let written = Change::Put { kind: "mail", id: "m".into(), json: mail.into() };
    store.commit(&[put("a", r#"{"root":"/h/app"}"#), session, written]).unwrap();

    // When
    store.relocate(&|path| rebased(path, Path::new("/h/.old"), Path::new("/h/.new"))).unwrap();

    // Then
    assert_eq!(store.load("session").unwrap(), [("s".to_owned(), r#"{"cwd":"/h/.new/worktrees/w"}"#.to_owned())]);
    assert_eq!(store.load("project").unwrap(), [("a".to_owned(), r#"{"root":"/h/app"}"#.to_owned())]);
    assert_eq!(store.load("mail").unwrap(), [("m".to_owned(), mail.to_owned())]);
}
