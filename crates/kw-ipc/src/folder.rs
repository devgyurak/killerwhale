//! Which folder has all data. It had another name before 0.2.0.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use kw_core::moving::{DATA, OLD_DATA};
use rustix::fs::{CWD, RenameFlags, renameat_with};

/// In the folder while it is being moved, so that the next start finishes what was cut off.
const MARK: &str = "moving";

fn is_gone(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

#[derive(Debug, Clone)]
pub struct DataFolder {
    home: PathBuf,
    /// One that was asked for by name is never moved.
    given: Option<PathBuf>,
}

impl DataFolder {
    /// `home` is that of the user.
    pub fn new(home: impl Into<PathBuf>, given: Option<PathBuf>) -> Self {
        Self { home: home.into(), given }
    }

    /// What `KILLERWHALE_HOME` names, or the one in the home of the user.
    pub fn of_user() -> Result<Self, String> {
        let given = std::env::var_os("KILLERWHALE_HOME").filter(|given| !given.is_empty());
        let given = given.map(std::path::absolute).transpose().map_err(|e| e.to_string())?;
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

    pub fn mark(&self) -> PathBuf {
        self.new_place().join(MARK)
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
        // An empty folder, or that of somebody else, must not hide the data of the user.
        let has_data = !self.is_begun() && (!is_gone(&new.join("state.db")) || !is_gone(&self.mark()));
        if has_data || is_gone(&old) || self.is_linked() { new } else { old }
    }

    /// Does it still have to be moved, or was that cut off?
    pub fn is_due(&self) -> bool {
        if self.given.is_some() {
            return false;
        }
        let is_folder = self.old_place().symlink_metadata().is_ok_and(|meta| meta.is_dir());
        !is_gone(&self.mark()) || (is_folder && (is_gone(&self.new_place()) || self.is_begun()))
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
        std::fs::File::create(&mark)?.sync_all()?;
        let put_link = || if self.is_begun() { Ok(()) } else { std::os::unix::fs::symlink(DATA, &new) };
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
            std::fs::write(file, "").unwrap();
        }
        home
    }

    #[rstest]
    #[case::nothing_yet(&[], ".seiren", false)]
    #[case::only_the_old_one(&[".killerwhale/state.db"], ".killerwhale", true)]
    #[case::only_the_new_one(&[".seiren/state.db"], ".seiren", false)]
    #[case::cut_off(&[".seiren/state.db", ".seiren/moving"], ".seiren", true)]
    #[case::old_one_made_again(&[".seiren/state.db", ".killerwhale/daemon.lock"], ".seiren", false)]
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
}
