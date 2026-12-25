//! The file with the settings, on a real disk.

use std::os::unix::fs::{PermissionsExt, symlink};

use kw_app::ports::SettingsFile;
use kw_store::TextFile;
use rstest::rstest;

#[test]
fn given_file_behind_a_link_when_writing_then_the_link_stays_and_the_file_keeps_its_rights() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let (link, real) = (dir.path().join("settings.toml"), dir.path().join("dotfiles.toml"));
    std::fs::write(&real, "old").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
    symlink(&real, &link).unwrap();
    let file = TextFile::new(link.clone());

    // When
    file.write(Some("old"), "new").unwrap();

    // Then
    assert_eq!((file.read(), std::fs::read_to_string(&real).unwrap()), (Ok(Some("new".into())), "new".into()));
    assert!(link.symlink_metadata().unwrap().is_symlink());
    assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o644);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[rstest]
#[case::changed(Some("theirs"), Some("old"))]
#[case::made(Some("theirs"), None)]
#[case::deleted(None, Some("old"))]
fn given_file_somebody_else_has_just_changed_when_writing_then_theirs_stays(
    #[case] now: Option<&str>,
    #[case] before: Option<&str>,
) {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.toml");
    now.into_iter().for_each(|text| std::fs::write(&path, text).unwrap());
    let file = TextFile::new(path);

    // When
    let written = file.write(before, "new");

    // Then
    assert_eq!(written, Err("somebody else has just changed it".into()));
    assert_eq!(file.read(), Ok(now.map(str::to_owned)));
}

#[test]
fn given_read_only_file_with_a_neighbor_when_writing_then_both_stay() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let (path, neighbor) = (dir.path().join("settings.toml"), dir.path().join("settings.toml.new"));
    std::fs::write(&path, "mine").unwrap();
    std::fs::write(&neighbor, "mine, too").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let file = TextFile::new(path.clone());

    // When
    let refused = file.write(Some("mine"), "new");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let written = file.write(Some("mine"), "new");

    // Then
    assert_eq!((refused, written), (Err("it is read-only".into()), Ok(())));
    assert_eq!(std::fs::read_to_string(neighbor).unwrap(), "mine, too");
}

#[test]
fn given_places_without_readable_text_when_reading_then_each_says_why_and_no_file_is_no_error() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name);
    std::fs::write(path("latin"), [0xe4]).unwrap();
    std::fs::write(path("large"), vec![b' '; (1 << 20) + 1]).unwrap();
    symlink(path("gone"), path("dangling")).unwrap();

    // When
    let read = |name: &str| TextFile::new(path(name)).read();

    // Then
    assert_eq!(read("none"), Ok(None));
    assert_eq!(read("latin"), Err("it is not text in UTF-8".into()));
    assert_eq!(read("large"), Err("it is larger than 1 MB".into()));
    assert_eq!(read(""), Err("it is not a file".into()));
    assert!(read("dangling").is_err());
}
