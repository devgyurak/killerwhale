//! Which folder has all data. It had another name before 0.2.0.

use std::ffi::OsString;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kw_app::api::Caller;
use kw_core::moving::{DATA, OLD_DATA};
use rustix::fs::{CWD, RenameFlags, renameat_with};

use crate::{Client, ClientError, Endpoint, Lock};

/// In the folder while it is being moved, so that the next start finishes what was cut off.
const MARK: &str = "moving";
/// Stays in a folder that was moved, and tells where it was.
const RECORD: &str = "moved-from-killerwhale";
/// In the folder that is used when nobody asks for another one. Only this tells it from one of the same name that somebody
/// has made on their own.
const USUAL: &str = "usual";
/// Git does not know the new place of all worktrees yet.
const LEFT: &str = "worktrees-to-follow";
/// What all of them say. A file of somebody else may have the same name.
const WORDS: &[u8] = b"killerwhale\n";

fn is_gone(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// Written by us to the end. Never what a link leads to.
fn is_ours(file: &Path) -> bool {
    file.symlink_metadata().is_ok_and(|meta| meta.is_file()) && std::fs::read(file).is_ok_and(|words| words == WORDS)
}

/// It is there as a whole or not at all. A file that has the name already stays as it is, and is an error unless it is ours.
fn write_mark(file: &Path) -> std::io::Result<()> {
    if is_ours(file) {
        return Ok(());
    }
    let new = file.with_extension(format!("new-{}", std::process::id()));
    let mut written = std::fs::File::create_new(&new)?;
    let mut write = || {
        written.write_all(WORDS)?;
        written.sync_all()?;
        Ok(renameat_with(CWD, &new, CWD, file, RenameFlags::NOREPLACE)?)
    };
    write().or_else(|error: std::io::Error| {
        // Only the one that we have made.
        let _ = std::fs::remove_file(&new);
        // Somebody else may have written the same at the same time.
        if is_ours(file) { Ok(()) } else { Err(error) }
    })
}

/// What can be in our folder before a daemon has used it: `sr hooks` keeps the files that it changes, a window can end
/// before it has written a mark, and the user can bring the settings from another computer.
const BEFORE_A_DAEMON: &[&str] =
    &["backups", "daemon.lock", "daemon.log", "extensions", "settings.toml", "window.lock", "worktrees"];

/// Is there anything, apart from the files that systems leave everywhere and what `is_known`? What cannot be read counts.
fn has_other(folder: &Path, is_known: impl Fn(&str) -> bool) -> bool {
    let is_other = |name: std::ffi::OsString| name.to_str().is_none_or(|name| name != ".DS_Store" && !is_known(name));
    match std::fs::read_dir(folder) {
        Ok(mut all) => all.any(|entry| entry.map_or(true, |entry| is_other(entry.file_name()))),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

#[derive(Debug, Clone)]
pub struct DataFolder {
    home: PathBuf,
    /// One that was asked for by name is never moved.
    given: Option<PathBuf>,
}

/// The folder that somebody has chosen, under the new or the old name of the variable. Two that differ are refused: with the
/// wrong one a script that only tries something would work on the data of the user.
fn given(new: Option<OsString>, old: Option<OsString>) -> Result<Option<PathBuf>, String> {
    let place = |given: Option<OsString>| {
        given.filter(|given| !given.is_empty()).map(std::path::absolute).transpose().map_err(|e| e.to_string())
    };
    let (new, old) = (place(new)?, place(old)?);
    if let (Some(new), Some(old)) = (&new, &old) {
        // The old place may be a link to the new one.
        let real = |place: &Path| std::fs::canonicalize(place).unwrap_or_else(|_| place.to_path_buf());
        if real(new) != real(old) {
            let (new, old) = (new.display(), old.display());
            return Err(format!(
                "SEIREN_HOME names {new} and KILLERWHALE_HOME, its old name, {old}; set only one of them"
            ));
        }
    }
    Ok(new.or(old))
}

impl DataFolder {
    /// `home` is that of the user.
    pub fn new(home: impl Into<PathBuf>, given: Option<PathBuf>) -> Self {
        Self { home: home.into(), given }
    }

    /// What `SEIREN_HOME` names, or the one in the home of the user. `KILLERWHALE_HOME` was its name before 0.2.0.
    pub fn of_user() -> Result<Self, String> {
        let given = given(std::env::var_os("SEIREN_HOME"), std::env::var_os("KILLERWHALE_HOME"))?;
        match std::env::home_dir().filter(|home| home.is_absolute()) {
            Some(home) => Ok(Self::new(home, given)),
            None if given.is_some() => Ok(Self::new("/", given)),
            None => Err("cannot find the home folder".into()),
        }
    }

    pub fn new_place(&self) -> PathBuf {
        self.home.join(DATA)
    }

    pub fn old_place(&self) -> PathBuf {
        self.home.join(OLD_DATA)
    }

    /// Was the folder here before the move? The home may have other names, by a link or in other letter case.
    pub fn was_in(&self, place: &Path) -> bool {
        let (Some(home), Some(name)) = (place.parent(), place.file_name()) else { return false };
        let is_name = name == OLD_DATA || name.eq_ignore_ascii_case(OLD_DATA) && self.ignores_case();
        // Two that cannot be looked at are not the same.
        let of = |place: &Path| place.metadata().ok().map(|meta| (meta.dev(), meta.ino()));
        is_name && of(home).is_some_and(|home| of(&self.home) == Some(home))
    }

    /// Does the disk take the folder in other letter case for the same one? For after the move.
    fn ignores_case(&self) -> bool {
        let own = |place: PathBuf| place.symlink_metadata().ok().map(|meta| (meta.dev(), meta.ino()));
        let new = own(self.new_place());
        new.is_some() && own(self.home.join(DATA.to_uppercase())) == new
    }

    fn mark(&self) -> PathBuf {
        self.new_place().join(MARK)
    }

    /// It has its new name, and the rest may not be done yet.
    pub fn is_named(&self) -> bool {
        is_ours(&self.mark())
    }

    /// Nothing of the move is left to do.
    pub fn finished(&self) -> std::io::Result<()> {
        write_mark(&self.new_place().join(RECORD))?;
        std::fs::remove_file(self.mark())
    }

    /// Git still has to be told about the worktrees.
    pub fn leave_worktrees(&self) -> std::io::Result<()> {
        write_mark(&self.new_place().join(LEFT))
    }

    pub fn has_left_worktrees(&self) -> bool {
        self.given.is_none() && is_ours(&self.new_place().join(LEFT))
    }

    pub fn worktrees_followed(&self) -> std::io::Result<()> {
        std::fs::remove_file(self.new_place().join(LEFT))
    }

    /// Where the data in `folder` was before it was moved. None when it never was, or when somebody has made a folder
    /// there since.
    pub fn before(folder: &Path) -> Option<PathBuf> {
        let old = folder.with_file_name(OLD_DATA);
        let is_moved = is_ours(&folder.join(RECORD)) || is_ours(&folder.join(MARK));
        let is_free = is_gone(&old) || std::fs::read_link(&old).is_ok_and(|to| folder.with_file_name(to) == folder);
        (is_moved && is_free).then_some(old)
    }

    /// The link that stays where the folder was.
    fn is_linked(&self) -> bool {
        std::fs::read_link(self.old_place()).is_ok_and(|to| self.home.join(to) == self.new_place())
    }

    /// The folder to use now.
    pub fn now(&self) -> PathBuf {
        let (new, old) = (self.new_place(), self.old_place());
        match &self.given {
            // Terminals that were started before the move still have the old name in their environment.
            Some(given) if *given == old && self.is_linked() => return new,
            Some(given) => return given.clone(),
            None => {}
        }
        if is_gone(&old) || self.is_linked() || self.is_usual() {
            return new;
        }
        // Both are there, and nothing was moved. An empty folder, that of somebody else, or one that was made to try
        // something must not hide the data of the user.
        let has_data = |folder: &Path| !is_gone(&folder.join("state.db"));
        if !self.is_begun() && has_data(&new) && !has_data(&old) { new } else { old }
    }

    fn is_usual(&self) -> bool {
        [MARK, RECORD, USUAL].iter().any(|name| is_ours(&self.new_place().join(name)))
    }

    /// Something is in the folder that we would use that is not from us. One that was asked for by name is never foreign, and
    /// neither is one that a daemon of ours has used under its name. The lock alone says nothing: only a daemon writes its
    /// process there.
    pub fn is_foreign(&self) -> bool {
        let new = self.new_place();
        if self.given.is_some() || self.now() != new || self.is_usual() || Endpoint::new(&new).owner().is_some() {
            return false;
        }
        // A daemon that could write nothing, as on a full disk, leaves an empty one.
        let is_empty = |name: &str| new.join(name).metadata().is_ok_and(|meta| meta.len() == 0);
        // The first thing a daemon writes is a mark, under a name that begins like this.
        has_other(&new, |name| {
            BEFORE_A_DAEMON.contains(&name) || name.starts_with(USUAL) || (name == "state.db" && is_empty(name))
        })
    }

    /// The old folder cannot get the new name, because that belongs to something else.
    pub fn is_taken(&self) -> bool {
        self.given.is_none() && self.now() == self.old_place() && !is_gone(&self.new_place()) && !self.is_free()
    }

    /// An empty folder is in nobody's way.
    fn is_free(&self) -> bool {
        let new = self.new_place();
        let is_folder = new.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        is_gone(&new)
            || self.is_begun()
            || (is_folder && std::fs::read_dir(new).is_ok_and(|mut all| all.next().is_none()))
    }

    /// Notes that the folder with the new name is the usual one, so that data which an older version writes under the old
    /// name later does not take its place. The folder has to be there.
    pub fn claim(&self) -> std::io::Result<()> {
        let is_usual = self.given.is_none() && self.now() == self.new_place();
        if is_usual { write_mark(&self.new_place().join(USUAL)) } else { Ok(()) }
    }

    /// Does it still have to be moved, or was that cut off?
    pub fn is_due(&self) -> bool {
        if self.given.is_some() {
            return false;
        }
        let is_folder = self.old_place().symlink_metadata().is_ok_and(|meta| meta.is_dir());
        self.is_named() || (is_folder && self.now() == self.old_place() && self.is_free())
    }

    /// The new name has only the link that will stay in the old place. Something has stopped the move just before it.
    fn is_begun(&self) -> bool {
        std::fs::read_link(self.new_place()).is_ok_and(|to| to == Path::new(DATA))
    }

    /// Gives the folder its new name. The folder and a link to it change places in one step: at no time is there nothing
    /// under the old name, where git would find worktrees missing, and somebody else could begin a new folder. Whoever
    /// calls has made sure that nobody uses it, and finishes the rest until it removes the mark.
    pub fn rename(&self) -> std::io::Result<()> {
        let (new, old) = (self.new_place(), self.old_place());
        let mark = old.join(MARK);
        write_mark(&mark)?;
        let put_link = || {
            if self.is_begun() {
                return Ok(());
            }
            // Only an empty one goes.
            let _ = std::fs::remove_dir(&new);
            std::os::unix::fs::symlink(DATA, &new)
        };
        let exchange = || renameat_with(CWD, &old, CWD, &new, RenameFlags::EXCHANGE).map_err(std::io::Error::from);
        put_link().and_then(|()| exchange()).inspect_err(|_| {
            // What is left of them says nothing, and the next move begins with them.
            let _ = std::fs::remove_file(&mark);
            let _ = if self.is_begun() { std::fs::remove_file(&new) } else { Ok(()) };
        })
    }

    /// The link in the old place, should somebody have removed it before the move was finished: programs that run,
    /// repositories, and the history of shells know that one.
    pub fn link(&self) -> std::io::Result<()> {
        if is_gone(&self.old_place()) { std::os::unix::fs::symlink(DATA, self.old_place()) } else { Ok(()) }
    }

    /// The lock of the window, and the folder it is on. While somebody moves the folder it is tried again for as long as
    /// `wait` says, and then it is an error. None when another window is open.
    pub fn lock_window(&self, mut wait: impl FnMut() -> bool) -> std::io::Result<Option<(Endpoint, Lock)>> {
        loop {
            let endpoint = Endpoint::new(self.now());
            match self.try_window(&endpoint) {
                // The socket depends on the name of the folder, which may have changed just before the lock.
                Ok(Tried::Locked(_)) if self.now() != endpoint.home() => continue,
                Ok(Tried::Locked(lock)) => return Ok(Some((endpoint, lock))),
                Ok(Tried::Open) => return Ok(None),
                Ok(Tried::Moving) => {}
                // It got its new name just now, and there is a link where we have looked.
                Err(_) if self.now() != endpoint.home() => {}
                Err(error) => return Err(error),
            }
            if !wait() {
                return Err(std::io::Error::new(ErrorKind::TimedOut, "another sr is still moving it"));
            }
        }
    }

    fn try_window(&self, endpoint: &Endpoint) -> std::io::Result<Tried> {
        if let Some(lock) = endpoint.lock_window()? {
            return Ok(Tried::Locked(lock));
        }
        // Whoever moves the folder has the lock of the daemon too, and gives it back last. No daemon answers then.
        if endpoint.lock()?.is_some() {
            // It may have been given back since we have looked.
            return Ok(endpoint.lock_window()?.map_or(Tried::Open, Tried::Locked));
        }
        let is_moving = matches!(Client::connect(endpoint, Caller::default()), Err(ClientError::NotRunning));
        Ok(if is_moving { Tried::Moving } else { Tried::Open })
    }
}

enum Tried {
    Locked(Lock),
    /// Another window has it.
    Open,
    Moving,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    /// A home with these files in it.
    fn home(files: &[&str]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for file in files {
            let file = home.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let is_mark = [MARK, RECORD, USUAL, LEFT].iter().any(|name| file.ends_with(name));
            std::fs::write(file, if is_mark { WORDS } else { b"data" }).unwrap();
        }
        home
    }

    #[rstest]
    #[case::nothing_yet(&[], ".seiren", false)]
    #[case::only_the_old_one(&[".killerwhale/state.db"], ".killerwhale", true)]
    #[case::only_the_new_one(&[".seiren/state.db"], ".seiren", false)]
    #[case::cut_off(&[".seiren/state.db", ".seiren/moving"], ".seiren", true)]
    #[case::old_one_made_again(&[".seiren/state.db", ".killerwhale/daemon.lock"], ".seiren", false)]
    #[case::two_that_have_data(&[".seiren/state.db", ".killerwhale/state.db"], ".killerwhale", false)]
    #[case::older_version_used_since(&[".seiren/state.db", ".seiren/usual", ".killerwhale/state.db"], ".seiren", false)]
    #[case::old_one_used_after_the_move(
        &[".seiren/state.db", ".seiren/moved-from-killerwhale", ".killerwhale/state.db"], ".seiren", false
    )]
    #[case::folder_of_somebody_else(&[".seiren/song.txt", ".killerwhale/state.db"], ".killerwhale", false)]
    fn given_folders_in_a_home_when_choosing_then_the_one_with_the_data_is_used(
        #[case] files: &[&str],
        #[case] used: &str,
        #[case] is_due: bool,
    ) {
        // Given
        let home = home(files);

        // When
        let data = DataFolder::new(home.path(), None);

        // Then
        assert_eq!((data.now(), data.is_due()), (home.path().join(used), is_due));
    }

    #[rstest]
    #[case::as_we_call_it("me/.killerwhale", true)]
    #[case::home_behind_a_link("link/.killerwhale", true)]
    #[case::in_another_folder("other/.killerwhale", false)]
    #[case::in_one_that_is_gone("gone/.killerwhale", false)]
    #[case::longer_name("me/.killerwhales", false)]
    #[case::new_name("me/.seiren", false)]
    #[case::the_home_itself("me", false)]
    fn given_folder_that_has_moved_when_asking_for_a_place_then_only_that_in_the_home_was_it(
        #[case] place: &str,
        #[case] expected: bool,
    ) {
        // Given
        let folder = home(&["me/.seiren/state.db", "other/.killerwhale/state.db"]);
        std::os::unix::fs::symlink("me", folder.path().join("link")).unwrap();

        // When
        let was_in = DataFolder::new(folder.path().join("me"), None).was_in(&folder.path().join(place));

        // Then
        assert_eq!(was_in, expected);
    }

    #[test]
    fn given_old_name_in_other_letter_case_when_asking_for_it_then_the_disk_decides() {
        // Given
        let folder = home(&["me/.seiren/state.db"]);

        // When
        let was_in = DataFolder::new(folder.path().join("me"), None).was_in(&folder.path().join("me/.Killerwhale"));

        // Then
        assert_eq!(was_in, folder.path().join("ME").exists());
    }

    #[rstest]
    #[case::nobody_has(None, None, None)]
    #[case::new_name(Some("/a"), None, Some("/a"))]
    #[case::old_name(None, Some("/b"), Some("/b"))]
    #[case::empty_new_name(Some(""), Some("/b"), Some("/b"))]
    #[case::both_with_the_same(Some("/a"), Some("/a"), Some("/a"))]
    fn given_names_of_the_variable_when_reading_the_folder_then_the_one_that_is_set_counts(
        #[case] new: Option<&str>,
        #[case] old: Option<&str>,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let (new, old) = (new.map(OsString::from), old.map(OsString::from));

        // When
        let place = given(new, old);

        // Then
        assert_eq!(place, Ok(expected.map(PathBuf::from)));
    }

    #[test]
    fn given_old_name_with_the_link_to_the_moved_folder_when_reading_it_then_both_mean_the_same() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let (new, old) = (home.path().join(".seiren"), home.path().join(".killerwhale"));
        std::os::unix::fs::symlink(".seiren", &old).unwrap();

        // When
        let place = given(Some(new.clone().into()), Some(old.into()));

        // Then
        assert_eq!(place, Ok(Some(new)));
    }

    #[test]
    fn given_two_names_for_two_folders_when_reading_them_then_neither_is_taken() {
        // Given
        let (new, old) = ("/real", "/only-to-try");

        // When
        let refused = given(Some(new.into()), Some(old.into())).unwrap_err();

        // Then
        assert!(refused.contains("set only one of them"), "{refused}");
    }

    #[test]
    fn given_folder_that_was_asked_for_when_choosing_then_it_is_used_and_never_moved() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let old = home.path().join(".killerwhale");

        // When
        let data = DataFolder::new(home.path(), Some(old.clone()));

        // Then
        assert_eq!((data.now(), data.is_due()), (old, false));
    }

    #[test]
    fn given_moved_folder_when_a_terminal_still_asks_for_the_old_one_then_it_gets_the_new_one() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let data = DataFolder::new(home.path(), None);
        data.rename().unwrap();

        // When
        let asked = DataFolder::new(home.path(), Some(home.path().join(".killerwhale")));

        // Then
        assert_eq!(asked.now(), home.path().join(".seiren"));
        assert!(home.path().join(".killerwhale/state.db").is_file());
    }

    #[test]
    fn given_old_place_that_leads_to_a_disk_that_is_away_when_choosing_then_no_new_folder_is_begun() {
        // Given
        let home = home(&[]);
        std::os::unix::fs::symlink("/nowhere/data", home.path().join(".killerwhale")).unwrap();

        // When
        let data = DataFolder::new(home.path(), None);

        // Then
        assert_eq!((data.now(), data.is_due()), (home.path().join(".killerwhale"), false));
    }

    #[test]
    fn given_folder_with_data_when_it_gets_its_new_name_then_the_old_one_leads_there_at_once() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let data = DataFolder::new(home.path(), None);

        // When
        data.rename().unwrap();

        // Then
        assert!(home.path().join(".seiren").symlink_metadata().unwrap().is_dir());
        assert_eq!(std::fs::read_link(home.path().join(".killerwhale")).unwrap(), Path::new(".seiren"));
        assert_eq!((data.now(), data.is_due()), (home.path().join(".seiren"), true));
    }

    #[test]
    fn given_move_that_was_stopped_before_the_new_name_when_moving_again_then_it_is_moved() {
        // Given
        let home = home(&[".killerwhale/state.db", ".killerwhale/moving"]);
        std::os::unix::fs::symlink(".seiren", home.path().join(".seiren")).unwrap();
        let data = DataFolder::new(home.path(), None);
        let before = (data.now(), data.is_due());

        // When
        data.rename().unwrap();

        // Then
        assert_eq!(before, (home.path().join(".killerwhale"), true));
        assert_eq!(data.now(), home.path().join(".seiren"));
        assert!(home.path().join(".seiren/state.db").is_file());
    }

    #[test]
    fn given_name_that_is_taken_when_moving_then_both_folders_stay_as_they_are() {
        // Given
        let home = home(&[".killerwhale/state.db", ".seiren/song.txt"]);
        let data = DataFolder::new(home.path(), None);

        // When
        let moved = data.rename();

        // Then
        assert!(moved.is_err());
        assert!(home.path().join(".seiren/song.txt").is_file() && home.path().join(".killerwhale/state.db").is_file());
        assert!(!home.path().join(".killerwhale/moving").exists());
    }

    #[rstest]
    #[case::text("the furniture on Friday\n")]
    #[case::more_than_our_words("killerwhale\nand more")]
    #[case::a_part_of_our_words("killer")]
    #[case::nothing("")]
    fn given_file_of_the_user_with_the_name_of_our_mark_when_moving_then_nothing_is_moved_and_it_stays(
        #[case] text: &str,
    ) {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let file = home.path().join(".killerwhale/moving");
        std::fs::write(&file, text).unwrap();
        let data = DataFolder::new(home.path(), None);

        // When
        let moved = data.rename();

        // Then
        assert!(moved.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert_eq!(data.now(), home.path().join(".killerwhale"));
    }

    #[test]
    fn given_link_with_the_name_of_our_mark_when_moving_then_what_it_leads_to_keeps_its_text() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let settings = home.path().join(".killerwhale/settings.toml");
        std::fs::write(&settings, "text_size = 115\n").unwrap();
        std::os::unix::fs::symlink("settings.toml", home.path().join(".killerwhale/moving")).unwrap();

        // When
        let moved = DataFolder::new(home.path(), None).rename();

        // Then
        assert!(moved.is_err());
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), "text_size = 115\n");
    }

    #[rstest]
    #[case::moved(&[".seiren/moved-from-killerwhale"], true)]
    #[case::not_finished(&[".seiren/moving"], true)]
    #[case::made_by_somebody(&[".seiren/state.db"], false)]
    #[case::usual_since_the_beginning(&[".seiren/usual"], false)]
    #[case::another_one_there_now(&[".seiren/moved-from-killerwhale", ".killerwhale/state.db"], false)]
    fn given_folder_with_the_new_name_when_asking_where_it_was_then_only_a_moved_one_has_an_answer(
        #[case] files: &[&str],
        #[case] is_moved: bool,
    ) {
        // Given
        let home = home(files);

        // When
        let before = DataFolder::before(&home.path().join(".seiren"));

        // Then
        assert_eq!(before, is_moved.then(|| home.path().join(".killerwhale")));
    }

    #[test]
    fn given_folder_that_is_being_moved_when_the_window_opens_then_it_waits_and_uses_the_new_place() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        let data = DataFolder::new(home.path(), None);
        let mut held = Endpoint::new(data.now()).lock_all().unwrap().ok();

        // When
        let locked = data.lock_window(|| {
            data.rename().unwrap();
            held.take().is_some()
        });

        // Then
        assert_eq!(locked.unwrap().unwrap().0.home(), home.path().join(".seiren"));
    }

    #[test]
    fn given_open_window_when_another_one_opens_then_it_is_told_at_once() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let data = DataFolder::new(home.path(), None);
        let _open = Endpoint::new(data.now()).lock_window().unwrap().unwrap();
        let mut waited = 0;

        // When
        let locked = data.lock_window(|| {
            waited += 1;
            false
        });

        // Then
        assert!(locked.unwrap().is_none());
        assert_eq!(waited, 0);
    }

    #[test]
    fn given_new_folder_that_was_claimed_when_an_older_version_makes_the_old_one_then_the_new_one_stays_in_use() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let data = DataFolder::new(home.path(), None);
        data.claim().unwrap();

        // When
        std::fs::create_dir(home.path().join(".killerwhale")).unwrap();
        std::fs::write(home.path().join(".killerwhale/state.db"), "").unwrap();

        // Then
        assert_eq!((data.now(), data.is_due()), (home.path().join(".seiren"), false));
    }

    #[test]
    fn given_folder_that_was_asked_for_when_claiming_then_nothing_is_written() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let new = home.path().join(".seiren");

        // When
        DataFolder::new(home.path(), Some(new.clone())).claim().unwrap();

        // Then
        assert_eq!(std::fs::read_dir(new).unwrap().count(), 1);
    }

    #[test]
    fn given_move_that_ends_while_the_window_looks_when_it_opens_then_it_gets_its_lock() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let data = DataFolder::new(home.path(), None);
        let mut held = Endpoint::new(data.now()).lock_all().unwrap().ok();
        let mut waited = 0;

        // When
        let locked = data.lock_window(|| {
            waited += 1;
            held.take().is_some()
        });

        // Then
        assert!(locked.unwrap().is_some());
        assert_eq!(waited, 1);
    }

    #[rstest]
    #[case::nothing_there(&[], false)]
    #[case::ours(&[".seiren/usual", ".seiren/state.db"], false)]
    #[case::hooks_before_the_first_daemon(&[".seiren/backups/settings.json"], false)]
    #[case::window_that_ended_at_once(&[".seiren/window.lock"], false)]
    #[case::settings_from_another_computer(&[".seiren/settings.toml"], false)]
    #[case::only_a_lock_from_us(&[".seiren/daemon.lock", ".seiren/state.db"], true)]
    #[case::mark_that_is_being_written(&[".seiren/usual.new-7"], false)]
    #[case::of_another_program(&[".seiren/state.db"], true)]
    #[case::not_used_because_of_the_old_one(&[".seiren/song.txt", ".killerwhale/state.db"], false)]
    fn given_folder_with_the_new_name_when_nothing_was_moved_then_that_of_another_program_is_known(
        #[case] files: &[&str],
        #[case] expected: bool,
    ) {
        // Given
        let home = home(files);

        // When
        let is_foreign = DataFolder::new(home.path(), None).is_foreign();

        // Then
        assert_eq!(is_foreign, expected);
    }

    #[test]
    fn given_empty_folder_with_the_new_name_when_moving_then_the_data_takes_its_place() {
        // Given
        let home = home(&[".killerwhale/state.db"]);
        std::fs::create_dir(home.path().join(".seiren")).unwrap();
        let data = DataFolder::new(home.path(), None);
        let is_due = data.is_due();

        // When
        data.rename().unwrap();

        // Then
        assert!(is_due && !data.is_taken());
        assert!(home.path().join(".seiren/state.db").is_file());
    }

    #[test]
    fn given_folder_that_a_daemon_has_used_under_its_name_when_nobody_asks_for_it_then_it_is_ours() {
        // Given
        let home = home(&[".seiren/state.db"]);
        std::fs::write(home.path().join(".seiren/daemon.lock"), "4711").unwrap();

        // When
        let is_foreign = DataFolder::new(home.path(), None).is_foreign();

        // Then
        assert!(!is_foreign);
    }

    #[test]
    fn given_file_with_the_name_of_our_temporary_one_when_writing_a_mark_then_it_stays() {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let other = folder.path().join(format!("usual.new-{}", std::process::id()));
        std::fs::write(&other, "a song").unwrap();

        // When
        let written = write_mark(&folder.path().join(USUAL));

        // Then
        assert!(written.is_err());
        assert_eq!(std::fs::read_to_string(other).unwrap(), "a song");
    }

    #[test]
    fn given_empty_database_of_a_first_start_on_a_full_disk_when_starting_again_then_the_folder_is_ours() {
        // Given
        let home = home(&[".seiren/daemon.log"]);
        std::fs::write(home.path().join(".seiren/state.db"), "").unwrap();

        // When
        let is_foreign = DataFolder::new(home.path(), None).is_foreign();

        // Then
        assert!(!is_foreign);
    }

    #[test]
    fn given_move_that_does_not_end_when_the_window_has_waited_then_it_does_not_say_that_one_is_open() {
        // Given
        let home = home(&[".seiren/state.db"]);
        let data = DataFolder::new(home.path(), None);
        let _held = Endpoint::new(data.now()).lock_all().unwrap().ok();

        // When
        let locked = data.lock_window(|| false);

        // Then
        assert_eq!(locked.err().map(|error| error.kind()), Some(ErrorKind::TimedOut));
    }
}
