//! The trash of the user.

use std::io::Result;
use std::path::Path;

/// The system does it itself, so that Finder can put the file back.
#[cfg(target_os = "macos")]
pub fn put(path: &Path) -> Result<()> {
    use std::io::Error;

    use objc2_foundation::{NSFileManager, NSURL};

    let url = NSURL::from_file_path(path).ok_or_else(|| Error::other("not a path the system knows"))?;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| Error::other(e.localizedDescription().to_string()))
}

/// As the desktops do it: https://specifications.freedesktop.org/trash-spec/latest/
#[cfg(not(target_os = "macos"))]
pub fn put(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute());
    let own = own.or_else(|| Some(std::env::home_dir()?.join(".local/share")));
    let own = own.ok_or_else(|| std::io::Error::other("there is no home folder"))?.join("Trash");
    std::fs::create_dir_all(&own)?;
    let volume = path.symlink_metadata()?.dev();
    if own.metadata()?.dev() == volume {
        return put_in(&own, path, path);
    }
    // Moving it to another volume would copy it. Each has a trash of its own.
    let is_there = |folder: &&Path| folder.symlink_metadata().is_ok_and(|meta| meta.dev() == volume);
    let top = path.ancestors().skip(1).take_while(is_there).last();
    let top = top.ok_or_else(|| std::io::Error::other("this volume has no trash"))?;
    let trash = top.join(format!(".Trash-{}", rustix::process::getuid().as_raw()));
    put_in(&trash, path, path.strip_prefix(top).unwrap_or(path))
}

/// `named`: how the trash remembers where it was.
#[cfg(any(test, not(target_os = "macos")))]
fn put_in(trash: &Path, path: &Path, named: &Path) -> Result<()> {
    use std::io::{Error, ErrorKind, Write};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};

    use rustix::fs::{CWD, RenameFlags};

    let (files, infos) = (trash.join("files"), trash.join("info"));
    for folder in [&files, &infos] {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        for part in [trash, folder] {
            // A link there would lead the files somewhere else, and on a shared volume another user may have made it.
            let meta = part.symlink_metadata()?;
            let is_own = meta.uid() == rustix::process::getuid().as_raw() && meta.mode() & 0o022 == 0;
            if !meta.is_dir() || !is_own {
                return Err(Error::other("the trash is not a folder that only you can change"));
            }
        }
    }
    let name = path.file_name().ok_or_else(|| Error::from(ErrorKind::InvalidInput))?;
    let place: String = named
        .as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| match byte {
            b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
            byte if byte.is_ascii_alphanumeric() => char::from(*byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect();
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let text = format!("[Trash Info]\nPath={place}\nDeletionDate={}\n", date(seconds));
    for number in 1..10_000_u32 {
        let mut own = name.to_os_string();
        if number > 1 {
            own.push(format!(".{number}"));
        }
        let mut info_name = own.clone();
        info_name.push(".trashinfo");
        let info = infos.join(info_name);
        // Whoever makes this file owns the name.
        let mut file = match std::fs::File::options().write(true).create_new(true).mode(0o600).open(&info) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            opened => opened?,
        };
        let moved = file
            .write_all(text.as_bytes())
            .and_then(|()| Ok(rustix::fs::renameat_with(CWD, path, CWD, files.join(&own), RenameFlags::NOREPLACE)?));
        let Err(e) = moved else { return Ok(()) };
        let _ = std::fs::remove_file(&info);
        if e.kind() != ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    Err(Error::from(ErrorKind::AlreadyExists))
}

/// `2026-12-24T09:30:00`, in UTC: the zone of the user is not known here.
#[cfg(any(test, not(target_os = "macos")))]
fn date(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Years begin in March, so that the odd day is the last one.
    let shifted = days + 719_468;
    let (era, of_era) = (shifted / 146_097, shifted % 146_097);
    let year = (of_era - of_era / 1460 + of_era / 36524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let year = year + era * 400 + next;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", rest / 3600, rest / 60 % 60, rest % 60)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_two_files_of_one_name_when_trashing_them_then_both_can_be_put_back() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let (trash, file) = (dir.path().join("Trash"), dir.path().join("my caf\u{e9}.md"));
        std::fs::write(&file, "one").unwrap();
        put_in(&trash, &file, &file).unwrap();
        std::fs::write(&file, "two").unwrap();

        // When
        put_in(&trash, &file, Path::new("my caf\u{e9}.md")).unwrap();

        // Then
        let text = |path: &str| std::fs::read_to_string(trash.join(path)).unwrap();
        assert!(!file.exists());
        assert_eq!((text("files/my caf\u{e9}.md"), text("files/my caf\u{e9}.md.2")), ("one".into(), "two".into()));
        assert!(
            text("info/my caf\u{e9}.md.2.trashinfo")
                .starts_with("[Trash Info]\nPath=my%20caf%C3%A9.md\nDeletionDate=20")
        );
    }

    #[test]
    fn given_trash_that_others_may_change_when_trashing_a_file_then_it_stays() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let (trash, file) = (dir.path().join("Trash"), dir.path().join("notes.md"));
        std::fs::write(&file, "mine").unwrap();
        std::fs::create_dir(&trash).unwrap();
        std::fs::set_permissions(&trash, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();

        // When
        let result = put_in(&trash, &file, &file);

        // Then
        assert!(result.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    }

    #[rstest]
    #[case::beginning(0, "1970-01-01T00:00:00")]
    #[case::leap_day(951_782_400, "2000-02-29T00:00:00")]
    #[case::end_of_year(1_798_761_599, "2026-12-31T23:59:59")]
    fn given_seconds_when_writing_the_date_then_it_is_that_of_the_calendar(
        #[case] seconds: u64,
        #[case] expected: &str,
    ) {
        // Given
        let written = expected;

        // When
        let date = date(seconds);

        // Then
        assert_eq!(date, written);
    }
}
