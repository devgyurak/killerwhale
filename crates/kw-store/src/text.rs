//! A small text file that somebody else edits as well.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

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
    /// Nobody may look while the file is not there for a moment.
    one_at_a_time: Mutex<()>,
}

impl TextFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path, one_at_a_time: Mutex::default() }
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.one_at_a_time.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts the file back that a daemon has moved away before it died. When the new one is there already, the old one goes aside:
    /// it must not come back once somebody deletes the file.
    fn recover(&self) {
        let behind_link = || Some(self.path.parent()?.join(std::fs::read_link(&self.path).ok()?));
        let target = behind_link().unwrap_or_else(|| self.path.clone());
        let old = beside(&target, "before");
        if is_missing(&old) {
            return;
        }
        if is_cut_short(&target, [&beside(&target, "new"), &old]) {
            // When it stays, so does the old one.
            let _ = drop_cut_short(&target, [&beside(&target, "new"), &old]);
        }
        // It is still there when this fails, and the next one tries again.
        if is_missing(&target) {
            let _ = put_back(&old, &target);
        } else if let Ok(aside) = aside(&target) {
            let _ = std::fs::rename(&old, aside);
        }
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
        let temporary = beside(&target, "new");
        // Left behind by one that died, which may have been when an editor's text was in it.
        for left in [&temporary, &beside(&target, "before")] {
            if !is_missing(left) {
                std::fs::rename(left, aside(&target)?).map_err(failed)?;
            }
        }
        let write = || {
            let mut file = std::fs::File::options().write(true).create_new(true).mode(mode).open(&temporary)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.write_all(new.as_bytes())?;
            file.sync_all()
        };
        let ready = write().map_err(failed).and_then(|()| {
            if read(&self.path).map_err(failed)?.as_deref() == before { Ok(()) } else { Err(Unwritten::Changed) }
        });
        // What matters is that it was not put in place.
        ready.inspect_err(|_| drop(std::fs::remove_file(&temporary)))?;
        put(&temporary, &target, before, new)
    }
}

fn beside(path: &Path, what: &str) -> PathBuf {
    path.with_file_name(format!(".{}.killerwhale-{what}", path.file_name().unwrap_or_default().to_string_lossy()))
}

/// A free name for what somebody else had. What is still there from another time is all that somebody has of it.
fn aside(path: &Path) -> Result<PathBuf, Unwritten> {
    let mut all = (1..=MOST_ASIDE).map(|n| beside(path, &format!("old-{n}")));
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
        // This disk can do neither, such as one in the network. On Linux the last two are the same.
        (Err(e), _) if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP].contains(&e) => {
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

/// The same without a swap. For a moment there is no file, and who dies then leaves the old one where
/// [`TextFile::recover`] finds it.
fn put_in_steps(temporary: &Path, target: &Path, before: Option<&str>) -> Result<(), Unwritten> {
    let old = beside(target, "before");
    if let Some(before) = before {
        std::fs::rename(target, &old).map_err(failed)?;
        if !read(&old).is_ok_and(|now| now.as_deref() == Some(before)) {
            return give_back(&old, target);
        }
    }
    let is_put = put_back(temporary, target);
    if is_put.is_err() && before.is_some() {
        give_back(&old, target).or_else(|e| if e == Unwritten::Changed { Ok(()) } else { Err(e) })?;
    }
    let is_put = is_put.map_err(failed)?;
    if before.is_some() {
        // What was there is of no use any more.
        std::fs::remove_file(&old).map_err(failed)?;
    }
    if is_put { Ok(()) } else { Err(Unwritten::Changed) }
}

/// Gives an editor back what they have saved. It is never lost when they have saved once more.
fn give_back(old: &Path, target: &Path) -> Result<(), Unwritten> {
    if put_back(old, target).map_err(failed)? {
        return Err(Unwritten::Changed);
    }
    let aside = aside(target)?;
    std::fs::rename(old, &aside).map_err(failed)?;
    Err(is_in(&aside))
}

/// Unlike a rename, this never replaces what is there. False when something is.
fn put_back(from: &Path, to: &Path) -> std::io::Result<bool> {
    if std::fs::hard_link(from, to).is_ok() {
        return std::fs::remove_file(from).map(|()| true);
    }
    put_without_links(from, to)
}

/// The same for a disk that has no hard links. It writes only into the file that it makes, so an editor that puts another one
/// there meanwhile wins. Who dies meanwhile leaves half of the text, which [`TextFile::recover`] knows by what is left beside it.
fn put_without_links(from: &Path, to: &Path) -> std::io::Result<bool> {
    let mode = std::fs::metadata(from)?.permissions().mode() & 0o777;
    let mut file = match std::fs::File::options().write(true).create_new(true).mode(mode).open(to) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    let written = std::fs::read(from).and_then(|text| file.write_all(&text)).and_then(|()| file.sync_all());
    // Half of it is worse than none.
    written.inspect_err(|_| drop(drop_cut_short(to, [from])))?;
    std::fs::remove_file(from).map(|()| true)
}

/// Is it only the beginning of one of these?
fn is_cut_short<const N: usize>(path: &Path, of: [&Path; N]) -> bool {
    let size = |path: &Path| path.symlink_metadata().ok().filter(std::fs::Metadata::is_file).map(|meta| meta.len());
    let Some(own) = size(path) else { return false };
    of.into_iter().filter(|whole| size(whole).is_some_and(|whole| own < whole && whole <= LARGEST)).any(|whole| {
        let (own, whole) = (std::fs::read(path), std::fs::read(whole));
        own.is_ok_and(|own| whole.is_ok_and(|whole| whole.starts_with(&own)))
    })
}

/// Deletes what is cut short, but not what an editor has put in its place since somebody looked.
fn drop_cut_short<const N: usize>(path: &Path, of: [&Path; N]) -> Result<(), Unwritten> {
    let aside = aside(path)?;
    std::fs::rename(path, &aside).map_err(failed)?;
    if is_cut_short(&aside, of) { std::fs::remove_file(&aside).map_err(failed) } else { give_back(&aside, path) }
}

/// Deletes the file, but not what an editor has put in its place since somebody looked.
fn take_away(path: &Path, before: &str) -> Result<(), Unwritten> {
    let aside = aside(path)?;
    std::fs::rename(path, &aside).map_err(failed)?;
    if read(&aside).is_ok_and(|now| now.as_deref() == Some(before)) {
        return std::fs::remove_file(&aside).map_err(failed);
    }
    give_back(&aside, path)
}

fn is_missing(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

impl SettingsFile for TextFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<Option<String>, String> {
        let _alone = self.lock();
        self.recover();
        read(&self.path)
    }

    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), Unwritten> {
        let _alone = self.lock();
        self.recover();
        // A link was made by the user, who wants the file behind it to stay.
        let is_link = self.path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        match new {
            None if !is_link => {
                if read(&self.path).map_err(failed)?.as_deref() != before {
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

    #[rstest]
    #[case::itself("settings.toml")]
    #[case::behind_a_link("link.toml")]
    fn given_daemon_that_died_while_the_file_was_moved_away_when_reading_it_then_it_is_back(#[case] name: &str) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("settings.toml", dir.path().join("link.toml")).unwrap();
        std::fs::write(dir.path().join(".settings.toml.killerwhale-before"), "the settings").unwrap();

        // When
        let found = TextFile::new(dir.path().join(name)).read();

        // Then
        assert_eq!(found, Ok(Some("the settings".into())));
        assert_eq!(std::fs::read_to_string(dir.path().join("settings.toml")).unwrap(), "the settings");
    }

    #[test]
    fn given_daemon_that_died_after_the_new_file_was_there_when_that_is_deleted_then_the_old_one_does_not_come_back() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let file = TextFile::new(dir.path().join("settings.toml"));
        std::fs::write(&file.path, "new").unwrap();
        std::fs::write(dir.path().join(".settings.toml.killerwhale-before"), "old").unwrap();

        // When
        let first = file.read();
        let gone = file.write(Some("new"), None);

        // Then
        assert_eq!((first, gone, file.read()), (Ok(Some("new".into())), Ok(()), Ok(None)));
        let aside = dir.path().join(".settings.toml.killerwhale-old-1");
        assert_eq!(std::fs::read_to_string(aside).unwrap(), "old");
    }

    #[rstest]
    #[case::nothing(b"")]
    #[case::half_of_the_new_one(b"the ne")]
    #[case::half_of_a_letter("the new \u{ac00}".as_bytes().split_last().unwrap().1)]
    #[case::half_of_the_old_one(b"o")]
    fn given_daemon_that_died_while_it_wrote_when_reading_the_file_then_the_old_one_is_back(#[case] half: &[u8]) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let file = TextFile::new(dir.path().join("settings.toml"));
        std::fs::write(&file.path, half).unwrap();
        std::fs::write(dir.path().join(".settings.toml.killerwhale-new"), "the new \u{ac00}").unwrap();
        std::fs::write(dir.path().join(".settings.toml.killerwhale-before"), "old").unwrap();

        // When
        let found = file.read();

        // Then
        assert_eq!(found, Ok(Some("old".into())));
    }

    #[rstest]
    #[case::free(None, true, "new")]
    #[case::taken(Some("saved by an editor"), false, "saved by an editor")]
    fn given_disk_without_hard_links_when_putting_a_text_back_then_nothing_is_replaced(
        #[case] there: Option<&str>,
        #[case] expected: bool,
        #[case] text: &str,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let (new, target) = (dir.path().join("new"), dir.path().join("settings.toml"));
        std::fs::write(&new, "new").unwrap();
        there.iter().for_each(|text| std::fs::write(&target, text).unwrap());

        // When
        let is_put = put_without_links(&new, &target).unwrap();

        // Then
        assert_eq!((is_put, std::fs::read_to_string(&target).unwrap().as_str()), (expected, text));
    }

    #[test]
    fn given_disk_that_takes_no_new_file_when_putting_a_text_there_in_steps_then_the_old_one_is_there_again() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.toml");
        std::fs::write(&target, "old").unwrap();

        // When
        let result = put_in_steps(&dir.path().join("is not there"), &target, Some("old"));

        // Then
        assert!(matches!(result, Err(Unwritten::Failed(_))), "{result:?}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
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
