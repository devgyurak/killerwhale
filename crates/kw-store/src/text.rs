//! A small text file that somebody else edits as well.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_app::ports::{SettingsFile, Unwritten};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use rustix::io::Errno;

/// No settings are this large, and it is read every few seconds.
const LARGEST: u64 = 1 << 20;
/// Each of them was left by two editors at once.
const MOST_ASIDE: u32 = 100;
const READ_ONLY: &str = "it is read-only";

fn failed(e: impl std::fmt::Display) -> Unwritten {
    Unwritten::Failed(e.to_string())
}

pub struct TextFile {
    path: PathBuf,
}

impl TextFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn replace(&self, before: Option<&str>, new: &str) -> Result<(), Unwritten> {
        // It may be a link into a repository with the user's configuration.
        let target = match std::fs::canonicalize(&self.path) {
            Ok(target) => target,
            Err(e) if e.kind() == ErrorKind::NotFound && self.path.symlink_metadata().is_err() => self.path.clone(),
            Err(e) => return Err(failed(e)),
        };
        let folder = target.parent().ok_or_else(|| failed("it has no folder"))?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder).map_err(failed)?;
        let mode = std::fs::metadata(&target).map_or(0o600, |meta| meta.permissions().mode() & 0o777);
        if mode & 0o200 == 0 {
            return Err(failed(READ_ONLY));
        }
        // Only one daemon runs for a folder, and it changes one file at a time.
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let temporary = target.with_file_name(format!(".{name}.killerwhale-new"));
        // Left behind by one that died, which may have been when an editor's text was in it.
        if !is_missing(&temporary) {
            std::fs::rename(&temporary, aside(&target)?).map_err(failed)?;
        }
        let write = || {
            let mut file = std::fs::File::options().write(true).create_new(true).mode(mode).open(&temporary)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.write_all(new.as_bytes())?;
            file.sync_all()
        };
        let ready = write().map_err(failed).and_then(|()| {
            if self.read().map_err(failed)?.as_deref() == before { Ok(()) } else { Err(Unwritten::Changed) }
        });
        // What matters is that it was not put in place.
        ready.inspect_err(|_| drop(std::fs::remove_file(&temporary)))?;
        put(&temporary, &target, before, new)
    }
}

/// A free name for what somebody else had. What is still there from another time is all that somebody has of it.
fn aside(path: &Path) -> Result<PathBuf, Unwritten> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut all = (1..=MOST_ASIDE).map(|n| path.with_file_name(format!(".{name}.killerwhale-old-{n}")));
    all.find(|aside| is_missing(aside)).ok_or_else(|| failed("its folder is full of old ones"))
}

fn is_in(aside: &Path) -> Unwritten {
    let why = "somebody else has changed it twice just now, and what they had the first time is in";
    failed(format!("{why} {}", aside.display()))
}

/// Puts the new text in place, but not over what an editor has saved since somebody looked. Of the temporary file only the
/// new text is deleted, and never what an editor had.
fn put(temporary: &Path, target: &Path, before: Option<&str>, new: &str) -> Result<(), Unwritten> {
    let drop_new = |result: Unwritten| {
        // It is written again the next time.
        let _ = std::fs::remove_file(temporary);
        Err(result)
    };
    let swap = || renameat_with(CWD, temporary, CWD, target, RenameFlags::EXCHANGE);
    let has = |path: &Path, text: &str| read(path).is_ok_and(|now| now.as_deref() == Some(text));
    let is_put = match before {
        None => renameat_with(CWD, temporary, CWD, target, RenameFlags::NOREPLACE),
        Some(_) => swap(),
    };
    match (is_put, before) {
        // This disk can do neither, such as one in the network.
        (Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP | Errno::OPNOTSUPP), _) => {
            return put_in_steps(temporary, target, before).or_else(drop_new);
        }
        (Err(Errno::EXIST | Errno::NOENT), _) => return drop_new(Unwritten::Changed),
        (Err(e), _) => return drop_new(failed(e)),
        (Ok(()), None) => return Ok(()),
        // What was there is of no use any more.
        (Ok(()), Some(before)) if has(temporary, before) => return std::fs::remove_file(temporary).map_err(failed),
        (Ok(()), Some(_)) => {}
    }
    // The temporary file is theirs now.
    if swap().is_ok() {
        if has(temporary, new) {
            return drop_new(Unwritten::Changed);
        }
        // They have saved once more meanwhile. The newest one stays in place, and when it is gone again, both are kept.
        let _ = swap();
    }
    let aside = aside(target)?;
    std::fs::rename(temporary, &aside).map_err(failed)?;
    Err(is_in(&aside))
}

/// The same without a swap. For a moment there is no file at all.
fn put_in_steps(temporary: &Path, target: &Path, before: Option<&str>) -> Result<(), Unwritten> {
    if let Some(before) = before {
        take_away(target, before)?;
    }
    if put_back(temporary, target).map_err(failed)? { Ok(()) } else { Err(Unwritten::Changed) }
}

/// Unlike a rename, this never replaces what is there. False when something is.
fn put_back(from: &Path, to: &Path) -> std::io::Result<bool> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from).map(|()| true),
        // This disk has no hard links.
        Err(_) if is_missing(to) => std::fs::rename(from, to).map(|()| true),
        Err(_) => Ok(false),
    }
}

/// Deletes the file, but not what an editor has put in its place since somebody looked.
fn take_away(path: &Path, before: &str) -> Result<(), Unwritten> {
    let aside = aside(path)?;
    std::fs::rename(path, &aside).map_err(failed)?;
    if read(&aside).is_ok_and(|now| now.as_deref() == Some(before)) {
        return std::fs::remove_file(&aside).map_err(failed);
    }
    if put_back(&aside, path).map_err(failed)? { Err(Unwritten::Changed) } else { Err(is_in(&aside)) }
}

fn is_missing(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

impl SettingsFile for TextFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<Option<String>, String> {
        read(&self.path)
    }

    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), Unwritten> {
        // A link was made by the user, who wants the file behind it to stay.
        let is_link = self.path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        match new {
            None if !is_link => {
                if self.read().map_err(failed)?.as_deref() != before {
                    return Err(Unwritten::Changed);
                }
                let Some(before) = before else { return Ok(()) };
                let mode = std::fs::metadata(&self.path).map_err(failed)?.permissions().mode();
                if mode & 0o200 == 0 {
                    return Err(failed(READ_ONLY));
                }
                take_away(&self.path, before)
            }
            new => self.replace(before, new.unwrap_or_default()),
        }
    }
}

fn read(path: &Path) -> Result<Option<String>, String> {
    // A pipe would never end, and nobody writes settings into one.
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_file() => return Err("it is not a file".into()),
        Err(e) if e.kind() == ErrorKind::NotFound && path.symlink_metadata().is_err() => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(_) => {}
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(LARGEST + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > LARGEST {
        return Err("it is larger than 1 MB".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "it is not text in UTF-8".to_owned())?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_file_that_an_editor_saves_after_the_last_look_when_it_goes_then_what_they_saved_stays() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let file = TextFile::new(dir.path().join("settings.toml"));
        std::fs::write(&file.path, "saved by an editor").unwrap();

        // When
        let gone = take_away(&file.path, "what was there at the last look");

        // Then
        assert_eq!((gone, file.read()), (Err(Unwritten::Changed), Ok(Some("saved by an editor".into()))));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn given_file_that_an_editor_saves_after_the_last_look_when_another_text_is_put_there_then_theirs_stays() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let (new, target) = (dir.path().join("new"), dir.path().join("settings.toml"));
        std::fs::write(&new, "new").unwrap();
        std::fs::write(&target, "saved by an editor").unwrap();

        // When
        let over = put(&new, &target, Some("what was there at the last look"), "new");
        let made = put(&new, &target, None, "new");

        // Then
        assert_eq!((over, made), (Err(Unwritten::Changed), Err(Unwritten::Changed)));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "saved by an editor");
    }

    #[rstest]
    #[case::saved_meanwhile(Some("what was there at the last look"), Err(Unwritten::Changed), "saved by an editor")]
    #[case::made_meanwhile(None, Err(Unwritten::Changed), "saved by an editor")]
    #[case::as_it_was(Some("saved by an editor"), Ok(()), "new")]
    fn given_disk_that_cannot_swap_files_when_a_text_is_put_there_then_nothing_of_an_editor_is_lost(
        #[case] before: Option<&str>,
        #[case] expected: Result<(), Unwritten>,
        #[case] text: &str,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let (new, target) = (dir.path().join("new"), dir.path().join("settings.toml"));
        std::fs::write(&new, "new").unwrap();
        std::fs::write(&target, "saved by an editor").unwrap();

        // When
        let result = put_in_steps(&new, &target, before);

        // Then
        assert_eq!((result, std::fs::read_to_string(&target).unwrap().as_str()), (expected, text));
    }

    #[test]
    fn given_text_of_an_editor_in_the_temporary_file_of_a_daemon_that_died_when_writing_then_it_is_kept() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let file = TextFile::new(dir.path().join("settings.toml"));
        std::fs::write(&file.path, "old").unwrap();
        std::fs::write(dir.path().join(".settings.toml.killerwhale-new"), "all that somebody has").unwrap();

        // When
        let written = file.write(Some("old"), Some("new"));

        // Then
        assert_eq!((written, file.read()), (Ok(()), Ok(Some("new".into()))));
        let left = dir.path().join(".settings.toml.killerwhale-old-1");
        assert_eq!(std::fs::read_to_string(left).unwrap(), "all that somebody has");
    }

    #[test]
    fn given_text_left_from_two_editors_at_once_when_the_file_goes_later_then_it_is_still_there() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let file = TextFile::new(dir.path().join("settings.toml"));
        let left = dir.path().join(".settings.toml.killerwhale-old-1");
        std::fs::write(&left, "all that somebody has").unwrap();
        std::fs::write(&file.path, "newer").unwrap();

        // When
        let gone = take_away(&file.path, "newer");

        // Then
        assert_eq!((gone, file.read()), (Ok(()), Ok(None)));
        assert_eq!(std::fs::read_to_string(left).unwrap(), "all that somebody has");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
