use std::os::unix::fs::symlink;

use kw_app::ports::Files;
use kw_host::SystemFiles;

#[test]
fn given_symlinked_folder_when_canonicalizing_then_real_path_is_returned() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("real/packages")).unwrap();
    symlink(dir.path().join("real"), dir.path().join("link")).unwrap();

    // When
    let through_link = SystemFiles.canonicalize(&dir.path().join("link/packages")).unwrap();

    // Then
    assert_eq!(through_link, SystemFiles.canonicalize(&dir.path().join("real/packages")).unwrap());
    assert!(through_link.as_path().ends_with("real/packages"));
}

#[test]
fn given_deleted_folder_when_canonicalizing_lossy_then_existing_part_is_resolved() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("real")).unwrap();
    symlink(dir.path().join("real"), dir.path().join("link")).unwrap();

    // When
    let path = SystemFiles.canonicalize_lossy(&dir.path().join("link/gone/deep")).unwrap();

    // Then
    assert!(path.as_path().ends_with("real/gone/deep"));
}

#[test]
fn given_broken_symlink_when_checking_then_the_name_is_taken() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    symlink("/nonexistent/target", dir.path().join("broken")).unwrap();

    // When
    let taken = SystemFiles.may_exist(&dir.path().join("broken"));

    // Then
    assert!(taken);
}

// Only the default macOS file system ignores letter case.
#[cfg(target_os = "macos")]
#[test]
fn given_different_case_when_canonicalizing_then_on_disk_spelling_is_used() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("MyApp")).unwrap();

    // When
    let path = SystemFiles.canonicalize(&dir.path().join("myapp")).unwrap();

    // Then
    assert!(path.as_path().ends_with("MyApp"));
}

/// The answer of the volume the tests run on, whichever that is.
#[test]
fn given_folder_that_is_gone_when_asking_about_letter_case_then_the_volume_is_asked() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("name"), "x").unwrap();

    // When
    let ignores_case = SystemFiles.ignores_case(&dir.path().join("gone/deep"));

    // Then
    assert_eq!(ignores_case, dir.path().join("NAME").exists());
}

#[test]
fn given_folder_that_is_held_when_it_is_moved_or_deleted_then_its_place_now_is_known() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("dev/app/web")).unwrap();
    let held = SystemFiles.hold(&root.join("dev/app/web")).unwrap();

    // When
    std::fs::rename(root.join("dev"), root.join("moved")).unwrap();
    std::os::unix::fs::symlink(root.join("moved"), root.join("dev")).unwrap();
    let moved = held.path();
    std::fs::remove_dir(root.join("moved/app/web")).unwrap();
    std::fs::create_dir(root.join("moved/app/web")).unwrap();

    // Then
    assert_eq!((moved, held.path()), (Some(root.join("moved/app/web")), None));
}

#[test]
fn given_folder_nobody_may_list_when_holding_it_then_it_is_followed() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("a/secret")).unwrap();
    std::fs::set_permissions(root.join("a/secret"), std::os::unix::fs::PermissionsExt::from_mode(0o300)).unwrap();

    // When
    let held = SystemFiles.hold(&root.join("a/secret")).unwrap();
    std::fs::rename(root.join("a"), root.join("b")).unwrap();

    // Then
    assert_eq!(held.path(), Some(root.join("b/secret")));
}

#[test]
fn given_folder_when_it_is_renamed_or_made_again_then_only_the_same_one_keeps_its_identity() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("old"), dir.path().join("new"));
    std::fs::create_dir(&old).unwrap();
    let before = SystemFiles.identity(&old);

    // When
    std::fs::rename(&old, &new).unwrap();
    let renamed = SystemFiles.identity(&new);
    std::fs::remove_dir(&new).unwrap();
    std::fs::create_dir(&new).unwrap();

    // Then
    assert!(before.is_some());
    assert_eq!(renamed, before);
    assert_ne!(SystemFiles.identity(&new), before);
}
