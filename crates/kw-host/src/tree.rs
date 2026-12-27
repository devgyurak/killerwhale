//! The files of a worktree. Every change stays inside of its root, wherever links lead.

use std::collections::HashSet;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::bring::{copy_whole, is_part};
use kw_app::ports::{FileError, FileRead, FileTree, Written};
use kw_core::files::{Entry, EntryKind, Found, HIDDEN, Search, copy_name, is_inside};
use kw_core::path::CanonicalPath;
use kw_core::source_control::stamp;
use kw_core::text::LARGEST_FILE;
use rustix::fs::{CWD, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::{search, trash};

/// More copies of one file than that are a mistake.
const MOST_COPIES: u32 = 1000;

pub struct DiskTree {
    /// Puts a file or folder in the trash of the user.
    trash: fn(&Path) -> std::io::Result<()>,
}

impl Default for DiskTree {
    fn default() -> Self {
        Self { trash: trash::put }
    }
}

type Result<T> = std::result::Result<T, FileError>;

/// The error for `path`, which is how the user knows the file.
fn failed(path: &Path) -> impl Fn(std::io::Error) -> FileError {
    move |e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => FileError::Missing(path.into()),
        ErrorKind::AlreadyExists => FileError::Exists(path.into()),
        ErrorKind::PermissionDenied => FileError::Failed(path.into(), "permission denied".into()),
        _ => FileError::Failed(path.into(), e.to_string()),
    }
}

fn mark(meta: &Metadata) -> u64 {
    stamp((meta.dev(), meta.ino(), meta.size(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()))
}

/// A device or pipe would block.
fn open(options: &mut OpenOptions, path: &Path) -> std::io::Result<File> {
    options.custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits().cast_signed()).open(path)
}

/// Refuses a real path in the data of git. Its written one may have led there through a link.
fn check_git(root: &CanonicalPath, real: &Path, path: &Path) -> Result<()> {
    let own = real.strip_prefix(root.as_path()).unwrap_or(real);
    let is_named = own.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git"));
    // Some volumes find `.git` also under names that look different.
    let same = |a: &Metadata, b: &Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    let git = real.parent().and_then(|folder| folder.join(".git").symlink_metadata().ok());
    let is_same = git.zip(real.symlink_metadata().ok()).is_some_and(|(git, real)| same(&git, &real));
    if is_named || is_same { Err(FileError::Unfit(path.into(), "git keeps its data there")) } else { Ok(()) }
}

/// Refuses a real path that is one of these folders, or has one inside.
fn check_free(real: &Path, path: &Path, keep: &[CanonicalPath]) -> Result<()> {
    let Ok(full) = CanonicalPath::new(real) else {
        return Err(FileError::Unfit(path.into(), "it is not a place in the workspace"));
    };
    // Whether the volume tells letter cases apart is not known here, so it is taken to be one that does not.
    if keep.iter().any(|other| full.may_have_contained(other, true)) {
        return Err(FileError::Unfit(path.into(), "a workspace is in it. Remove that first"));
    }
    Ok(())
}

/// Where a name is, once links in the folders above it are followed. The name itself may be a link.
fn place(root: &CanonicalPath, path: &Path) -> Result<PathBuf> {
    let (Some(name), true) = (path.file_name(), is_inside(path)) else { return Err(FileError::Outside(path.into())) };
    let above = path.parent().unwrap_or(Path::new(""));
    let folder = std::fs::canonicalize(root.as_path().join(above)).map_err(failed(above))?;
    if !folder.starts_with(root.as_path()) {
        return Err(FileError::Outside(path.into()));
    }
    let real = folder.join(name);
    check_git(root, &real, path)?;
    Ok(real)
}

/// The same for a name whose folders may be missing, and are made.
fn new_place(root: &CanonicalPath, path: &Path) -> Result<PathBuf> {
    if !is_inside(path) {
        return Err(FileError::Outside(path.into()));
    }
    // The root itself is never made again: its worktree was removed.
    std::fs::symlink_metadata(root.as_path()).map_err(failed(path))?;
    let mut folder = root.as_path().to_path_buf();
    for name in path.parent().into_iter().flat_map(Path::components) {
        folder.push(name);
        match std::fs::canonicalize(&folder) {
            Ok(real) if real.starts_with(root.as_path()) => {
                check_git(root, &real, path)?;
                folder = real;
            }
            Ok(_) => return Err(FileError::Outside(path.into())),
            // A link to nothing stands in the way, too.
            Err(e) if e.kind() == ErrorKind::NotFound => std::fs::create_dir(&folder).map_err(failed(path))?,
            Err(e) => return Err(failed(path)(e)),
        }
    }
    place(root, path)
}

fn kind_of(kind: std::fs::FileType) -> EntryKind {
    if kind.is_dir() {
        EntryKind::Folder
    } else if kind.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    }
}

/// Replaces the content of an open file and keeps everything else about it. `old` is put back when that fails.
fn replace(file: &mut File, old: &[u8], new: &[u8]) -> std::io::Result<()> {
    let put = |file: &mut File, bytes: &[u8]| {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(bytes)?;
        // After the text, so that the file is never empty on the way.
        file.set_len(bytes.len() as u64)
    };
    put(file, new).inspect_err(|_| drop(put(file, old)))?;
    file.sync_data()
}

/// Renames without ever replacing something.
fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let is_same = |a: &Metadata, b: &Metadata| (a.dev(), a.ino()) == (b.dev(), b.ino());
    if let (Ok(source), Ok(target)) = (from.symlink_metadata(), to.symlink_metadata()) {
        // `readme` can become `README` where both are the same file. Two hard links are two files.
        let is_respelled = is_same(&source, &target)
            && from.parent() == to.parent()
            && from.file_name().map(|name| name.to_string_lossy().to_lowercase())
                == to.file_name().map(|name| name.to_string_lossy().to_lowercase())
            && std::fs::read_dir(from.parent().unwrap_or(from))?
                .filter(|entry| {
                    entry.as_ref().is_ok_and(|entry| {
                        let name = entry.file_name();
                        Some(&*name) == from.file_name() || Some(&*name) == to.file_name()
                    })
                })
                .count()
                == 1;
        return if is_respelled { std::fs::rename(from, to) } else { Err(ErrorKind::AlreadyExists.into()) };
    }
    match rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // Some network volumes cannot do it. The look above has to be enough there.
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) if !to.starts_with(from) => std::fs::rename(from, to),
        result => Ok(result?),
    }
}

impl FileTree for DiskTree {
    fn list(&self, root: &CanonicalPath, folder: &Path) -> Result<Vec<Entry>> {
        if !folder.as_os_str().is_empty() && !is_inside(folder) {
            return Err(FileError::Outside(folder.into()));
        }
        let listed = std::fs::read_dir(root.as_path().join(folder)).map_err(failed(folder))?;
        let mut entries = Vec::new();
        for entry in listed {
            let entry = entry.map_err(failed(folder))?;
            let name = entry.file_name();
            if HIDDEN.iter().any(|hidden| name == *hidden) || is_part(&name) {
                continue;
            }
            let kind = entry.file_type().map_err(failed(folder))?;
            let is_link = kind.is_symlink();
            let kind =
                if is_link { std::fs::metadata(entry.path()).ok().map(|meta| meta.file_type()) } else { Some(kind) };
            let kind = kind.map_or(EntryKind::Other, kind_of);
            entries.push(Entry { name: name.into(), kind, is_link, is_ignored: false });
        }
        Ok(entries)
    }

    fn read(&self, root: &CanonicalPath, file: &Path, seen: Option<u64>, most: u64) -> Result<FileRead> {
        if !is_inside(file) {
            return Err(FileError::Outside(file.into()));
        }
        let path = root.as_path().join(file);
        // Asked again and again for every open file, so it is not opened without need.
        let meta = std::fs::metadata(&path).map_err(failed(file))?;
        if meta.is_dir() || meta.file_type().is_fifo() || meta.file_type().is_socket() || !meta.is_file() {
            return Err(FileError::Unfit(file.into(), "not a file"));
        }
        if seen == Some(mark(&meta)) {
            return Ok(FileRead::Same);
        }
        let opened = open(OpenOptions::new().read(true), &path).map_err(failed(file))?;
        // From before it is read: what is written meanwhile changes it.
        let meta = opened.metadata().map_err(failed(file))?;
        let mark = mark(&meta);
        if !meta.is_file() {
            return Err(FileError::Unfit(file.into(), "not a file"));
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len().min(most)).unwrap_or(0) + 1);
        opened.take(most + 1).read_to_end(&mut bytes).map_err(failed(file))?;
        Ok(if bytes.len() as u64 > most { FileRead::TooLarge { mark } } else { FileRead::Bytes { bytes, mark } })
    }

    fn write(
        &self,
        root: &CanonicalPath,
        file: &Path,
        bytes: &[u8],
        over: Option<u64>,
        may_create: bool,
    ) -> Result<Written> {
        if !is_inside(file) {
            return Err(FileError::Outside(file.into()));
        }
        let done = |opened: &File| Ok(Written::Done { mark: mark(&opened.metadata().map_err(failed(file))?) });
        match std::fs::canonicalize(root.as_path().join(file)) {
            Ok(real) if !real.starts_with(root.as_path()) => Err(FileError::Outside(file.into())),
            Ok(real) => {
                check_git(root, &real, file)?;
                let mut opened = open(OpenOptions::new().read(true).write(true), &real).map_err(failed(file))?;
                if !opened.metadata().map_err(failed(file))?.is_file() {
                    return Err(FileError::Unfit(file.into(), "not a file"));
                }
                let mut old = Vec::new();
                (&mut opened).take(LARGEST_FILE + 1).read_to_end(&mut old).map_err(failed(file))?;
                if old.len() as u64 > LARGEST_FILE {
                    // Nobody has seen that one in the editor, and it could not be put back when writing fails.
                    return match over {
                        Some(_) => Ok(Written::Changed),
                        None => Err(FileError::Unfit(file.into(), "it has become too large to be replaced here")),
                    };
                }
                if old == bytes {
                    return done(&opened);
                }
                if over.is_some_and(|over| over != stamp(&old[..])) {
                    return Ok(Written::Changed);
                }
                replace(&mut opened, &old, bytes).map_err(failed(file))?;
                done(&opened)
            }
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                if !may_create {
                    return Ok(Written::Missing);
                }
                let path = new_place(root, file)?;
                let mut opened = open(OpenOptions::new().write(true).create_new(true), &path).map_err(failed(file))?;
                let put = opened.write_all(bytes).and_then(|()| opened.sync_data());
                put.inspect_err(|_| drop(std::fs::remove_file(&path))).map_err(failed(file))?;
                done(&opened)
            }
            Err(e) => Err(failed(file)(e)),
        }
    }

    fn create(&self, root: &CanonicalPath, path: &Path, is_folder: bool) -> Result<()> {
        let full = new_place(root, path)?;
        if is_folder {
            std::fs::create_dir(full).map_err(failed(path))
        } else {
            open(OpenOptions::new().write(true).create_new(true), &full).map(drop).map_err(failed(path))
        }
    }

    fn copy(&self, root: &CanonicalPath, file: &Path) -> Result<PathBuf> {
        let from = place(root, file)?;
        let mut source = open(OpenOptions::new().read(true), &from).map_err(failed(file))?;
        let meta = source.metadata().map_err(failed(file))?;
        if !meta.is_file() {
            return Err(FileError::Unfit(file.into(), "only files can be duplicated"));
        }
        for number in 1..=MOST_COPIES {
            let name = copy_name(file, number);
            let to = from.with_file_name(name.file_name().unwrap_or_default());
            // Never open to more people than the first one, not even for a moment.
            let mode = meta.mode() & 0o777;
            let mut target = match open(OpenOptions::new().write(true).create_new(true).mode(mode), &to) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                opened => opened.map_err(failed(&name))?,
            };
            let copied =
                std::io::copy(&mut source, &mut target).and_then(|_| target.set_permissions(meta.permissions()));
            copied.inspect_err(|_| drop(std::fs::remove_file(&to))).map_err(failed(&name))?;
            return Ok(name);
        }
        Err(FileError::Exists(copy_name(file, MOST_COPIES)))
    }

    fn bring(&self, root: &CanonicalPath, from: &Path, into: &Path, stop: &AtomicBool) -> Result<(PathBuf, usize)> {
        let own = Path::new(from.file_name().ok_or_else(|| FileError::Unfit(from.into(), "it has no name"))?);
        if !from.is_absolute() {
            return Err(FileError::Unfit(from.into(), "it is not a whole path"));
        }
        // With a slash at its end a link would be followed.
        let from = &from.with_file_name(own);
        // Finds out that the folder is in the workspace, and that nobody else may write there.
        let target = place(root, &into.join(own))?;
        let folder = target.parent().unwrap_or(root.as_path());
        let meta = from.symlink_metadata().map_err(failed(from))?;
        if !meta.is_dir() && !meta.is_file() {
            return Err(FileError::Unfit(from.into(), "only files and folders can be copied, and no links"));
        }
        if meta.is_dir() && folder.starts_with(from.canonicalize().map_err(failed(from))?) {
            return Err(FileError::Unfit(from.into(), "a folder cannot be copied into itself"));
        }
        let (part, left_out) = copy_whole(from, folder, stop).map_err(|(path, e)| failed(&path)(e))?;
        // That may have taken long, and a link may be in the place of a folder by now.
        if place(root, &into.join(own))? != target {
            return Err(FileError::Outside(into.into()));
        }
        for number in 0..=MOST_COPIES {
            let name = if number == 0 { own.to_path_buf() } else { copy_name(own, number) };
            match rename_new(part.path(), &folder.join(&name)) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(failed(&into.join(name))(e)),
                Ok(()) => {
                    part.keep();
                    return Ok((into.join(name), left_out));
                }
            }
        }
        Err(FileError::Exists(into.join(own)))
    }

    fn rename(&self, root: &CanonicalPath, from: &Path, to: &Path, keep: &[CanonicalPath]) -> Result<()> {
        let source = place(root, from)?;
        check_free(&source, from, keep)?;
        source.symlink_metadata().map_err(failed(from))?;
        if to.starts_with(from) && to != from {
            return Err(FileError::Unfit(to.into(), "a folder cannot be moved into itself"));
        }
        let target = new_place(root, to)?;
        rename_new(&source, &target).map_err(failed(to))
    }

    fn trash(&self, root: &CanonicalPath, path: &Path, keep: &[CanonicalPath]) -> Result<()> {
        let full = place(root, path)?;
        check_free(&full, path, keep)?;
        full.symlink_metadata().map_err(failed(path))?;
        (self.trash)(&full).map_err(|e| FileError::Failed(path.into(), e.to_string()))
    }

    fn delete(&self, root: &CanonicalPath, path: &Path, keep: &[CanonicalPath]) -> Result<()> {
        let full = place(root, path)?;
        check_free(&full, path, keep)?;
        let meta = full.symlink_metadata().map_err(failed(path))?;
        // Neither follows links.
        if meta.is_dir() { std::fs::remove_dir_all(&full) } else { std::fs::remove_file(&full) }.map_err(failed(path))
    }

    fn names(&self, root: &CanonicalPath, skip: &[CanonicalPath], most: usize) -> Result<(Vec<PathBuf>, bool)> {
        Ok(search::names(root, &skip.iter().cloned().collect(), most))
    }

    fn search(&self, root: &CanonicalPath, skip: &[CanonicalPath], what: &Search, stop: &AtomicBool) -> Result<Found> {
        search::search(root, &skip.iter().cloned().collect::<HashSet<_>>(), what, stop)
            .map_err(|why| FileError::Failed(PathBuf::from(&what.text), why))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use rstest::rstest;

    use super::*;

    struct Desk {
        _dir: tempfile::TempDir,
        outside: PathBuf,
        root: CanonicalPath,
        tree: DiskTree,
    }

    fn desk() -> Desk {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("app/src")).unwrap();
        std::fs::create_dir(base.join("outside")).unwrap();
        std::fs::write(base.join("outside/theirs.txt"), "theirs").unwrap();
        std::fs::write(base.join("app/src/main.rs"), "fn main() {}\n").unwrap();
        Desk {
            root: CanonicalPath::new(base.join("app")).unwrap(),
            outside: base.join("outside"),
            _dir: dir,
            tree: DiskTree { trash: |_| Err(std::io::Error::other("no trash here")) },
        }
    }

    impl Desk {
        fn path(&self, path: &str) -> PathBuf {
            self.root.as_path().join(path)
        }

        fn text(&self, path: &str) -> String {
            std::fs::read_to_string(self.path(path)).unwrap()
        }

        fn names(&self, folder: &str) -> Vec<(String, EntryKind, bool)> {
            let mut found: Vec<_> = self.tree.list(&self.root, Path::new(folder)).unwrap();
            found.sort_by(|a, b| a.name.cmp(&b.name));
            found.into_iter().map(|it| (it.name.display().to_string(), it.kind, it.is_link)).collect()
        }

        fn write(&self, path: &str, text: &str, over: Option<&str>, may_create: bool) -> Result<Written> {
            let over = over.map(|over| stamp(over.as_bytes()));
            self.tree.write(&self.root, Path::new(path), text.as_bytes(), over, may_create)
        }
    }

    fn bytes_of(read: Result<FileRead>) -> Option<(Vec<u8>, u64)> {
        match read {
            Ok(FileRead::Bytes { bytes, mark }) => Some((bytes, mark)),
            _ => None,
        }
    }

    fn is_done(result: &Result<Written>) -> bool {
        matches!(result, Ok(Written::Done { .. }))
    }

    #[test]
    fn given_folder_with_links_when_listing_then_each_tells_what_it_leads_to() {
        // Given
        let desk = desk();
        std::fs::create_dir(desk.path(".git")).unwrap();
        std::fs::create_dir(desk.path("node_modules")).unwrap();
        std::fs::write(desk.path(".env"), "").unwrap();
        symlink("src", desk.path("folder")).unwrap();
        symlink("nowhere", desk.path("broken")).unwrap();

        // When
        let names = desk.names("");

        // Then
        let expected = [
            (".env", EntryKind::File, false),
            ("broken", EntryKind::Other, true),
            ("folder", EntryKind::Folder, true),
            ("src", EntryKind::Folder, false),
        ];
        assert_eq!(names, expected.map(|(name, kind, is_link)| (name.to_owned(), kind, is_link)));
        assert_eq!(desk.names("folder"), [("main.rs".to_owned(), EntryKind::File, false)]);
    }

    #[test]
    fn given_file_that_was_read_when_reading_again_then_it_comes_only_after_a_change() {
        // Given
        let desk = desk();
        let file = Path::new("src/main.rs");
        let known = bytes_of(desk.tree.read(&desk.root, file, None, 100)).map(|(_, mark)| mark);

        // When
        let same = desk.tree.read(&desk.root, file, known, 100).unwrap();
        std::fs::write(desk.path("src/main.rs"), "fn man() {}\n\n").unwrap();
        let other = desk.tree.read(&desk.root, file, known, 100).unwrap();
        let large = desk.tree.read(&desk.root, file, known, 5).unwrap();

        // Then
        assert_eq!(same, FileRead::Same);
        assert_eq!(bytes_of(Ok(other)).unwrap().0, b"fn man() {}\n\n");
        assert!(matches!(large, FileRead::TooLarge { .. }));
    }

    #[test]
    fn given_pipe_or_folder_when_reading_then_it_is_refused_at_once() {
        // Given
        let desk = desk();
        rustix::fs::mknodat(CWD, desk.path("pipe"), rustix::fs::FileType::Fifo, rustix::fs::Mode::RUSR, 0)
            .or_else(|_| std::os::unix::net::UnixListener::bind(desk.path("pipe")).map(drop))
            .unwrap();

        // When
        let results = ["pipe", "src"].map(|path| desk.tree.read(&desk.root, Path::new(path), None, 100));

        // Then
        assert!(results.iter().all(|result| matches!(result, Err(FileError::Unfit(..)))), "{results:?}");
    }

    #[test]
    fn given_file_somebody_else_changed_when_saving_then_their_text_stays() {
        // Given
        let desk = desk();
        std::fs::write(desk.path("src/main.rs"), "of an agent").unwrap();

        // When
        let guarded = desk.write("src/main.rs", "mine", Some("fn main() {}\n"), true).unwrap();
        let kept = desk.text("src/main.rs");
        let forced = desk.write("src/main.rs", "mine", None, true);

        // Then
        assert_eq!((guarded, kept.as_str()), (Written::Changed, "of an agent"));
        assert!(is_done(&forced));
        assert_eq!(desk.text("src/main.rs"), "mine");
    }

    #[test]
    fn given_program_with_another_name_when_saving_then_it_stays_the_same_file() {
        // Given
        let desk = desk();
        std::fs::set_permissions(desk.path("src/main.rs"), PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::hard_link(desk.path("src/main.rs"), desk.path("other-name")).unwrap();
        symlink("src/main.rs", desk.path("link")).unwrap();

        // When
        let saved = desk.write("link", "x", Some("fn main() {}\n"), false);

        // Then
        assert!(is_done(&saved));
        assert_eq!((desk.text("src/main.rs"), desk.text("other-name")), ("x".to_owned(), "x".to_owned()));
        assert_eq!(desk.path("src/main.rs").metadata().unwrap().mode() & 0o777, 0o755);
        assert!(desk.path("link").is_symlink());
    }

    #[test]
    fn given_deleted_file_when_saving_then_it_comes_back_only_when_the_user_means_it() {
        // Given
        let desk = desk();
        std::fs::remove_dir_all(desk.path("src")).unwrap();

        // When
        let automatic = desk.write("src/main.rs", "mine", Some("fn main() {}\n"), false).unwrap();
        let was_made = desk.path("src").exists();
        let meant = desk.write("src/main.rs", "mine", Some("fn main() {}\n"), true);

        // Then
        assert_eq!((automatic, was_made), (Written::Missing, false));
        assert!(is_done(&meant));
        assert_eq!(desk.text("src/main.rs"), "mine");
    }

    #[test]
    fn given_removed_worktree_when_saving_then_its_folder_is_not_made_again() {
        // Given
        let desk = desk();
        std::fs::remove_dir_all(desk.root.as_path()).unwrap();

        // When
        let saved = desk.write("src/main.rs", "mine", None, true);

        // Then
        assert!(matches!(saved, Err(FileError::Missing(_))), "{saved:?}");
        assert!(!desk.root.as_path().exists());
    }

    #[test]
    fn given_links_that_lead_outside_when_changing_things_then_nothing_there_is_touched() {
        // Given
        let desk = desk();
        symlink(&desk.outside, desk.path("out")).unwrap();
        symlink(desk.outside.join("theirs.txt"), desk.path("file")).unwrap();
        let (tree, root) = (&desk.tree, &desk.root);
        let theirs = Path::new("out/theirs.txt");

        // When
        let results = [
            desk.write("out/theirs.txt", "x", None, true).map(drop),
            desk.write("file", "x", None, true).map(drop),
            desk.write("../outside/theirs.txt", "x", None, true).map(drop),
            tree.create(root, Path::new("out/new"), false),
            tree.create(root, Path::new("out/new/deep"), true),
            tree.rename(root, theirs, Path::new("mine"), &[]),
            tree.rename(root, Path::new("src/main.rs"), Path::new("out/main.rs"), &[]),
            tree.copy(root, theirs).map(drop),
            tree.bring(root, &desk.path("src/main.rs"), Path::new("out"), &AtomicBool::new(false)).map(drop),
            tree.trash(root, theirs, &[]),
            tree.delete(root, theirs, &[]),
        ];

        // Then
        assert!(results.iter().all(|result| matches!(result, Err(FileError::Outside(_)))), "{results:?}");
        assert_eq!(std::fs::read_dir(&desk.outside).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(desk.outside.join("theirs.txt")).unwrap(), "theirs");
    }

    #[test]
    fn given_link_when_deleting_it_then_only_the_link_goes() {
        // Given
        let desk = desk();
        symlink(&desk.outside, desk.path("out")).unwrap();

        // When
        let deleted = desk.tree.delete(&desk.root, Path::new("out"), &[]);

        // Then
        assert_eq!(deleted, Ok(()));
        assert!(!desk.path("out").is_symlink());
        assert!(desk.outside.join("theirs.txt").exists());
    }

    #[test]
    fn given_name_that_is_taken_when_creating_or_moving_then_what_is_there_stays() {
        // Given
        let desk = desk();
        std::fs::write(desk.path("a"), "a").unwrap();
        std::fs::write(desk.path("b"), "b").unwrap();
        std::fs::hard_link(desk.path("a"), desk.path("A2")).unwrap();
        let (tree, root) = (&desk.tree, &desk.root);

        // When
        let results = [
            tree.create(root, Path::new("a"), false),
            tree.create(root, Path::new("src"), true),
            tree.rename(root, Path::new("b"), Path::new("a"), &[]),
            tree.rename(root, Path::new("a"), Path::new("A2"), &[]),
        ];

        // Then
        assert!(results.iter().all(|result| matches!(result, Err(FileError::Exists(_)))), "{results:?}");
        assert_eq!((desk.text("a"), desk.text("b"), desk.text("A2")), ("a".into(), "b".into(), "a".into()));
    }

    #[rstest]
    #[case::into_new_folders("src/main.rs", "lib/deep/main.rs")]
    #[case::other_letter_case("src/main.rs", "src/Main.rs")]
    #[case::folder("src", "source")]
    fn given_free_name_when_moving_then_only_the_name_changes(#[case] from: &str, #[case] to: &str) {
        // Given
        let desk = desk();
        let before = desk.path(from).metadata().unwrap().ino();

        // When
        let moved = desk.tree.rename(&desk.root, Path::new(from), Path::new(to), &[]);

        // Then
        assert_eq!(moved, Ok(()));
        assert_eq!(desk.path(to).canonicalize().unwrap(), desk.path(to));
        assert_eq!(desk.path(to).metadata().unwrap().ino(), before);
    }

    #[test]
    fn given_folder_when_moving_it_into_itself_then_nothing_happens() {
        // Given
        let desk = desk();

        // When
        let moved = desk.tree.rename(&desk.root, Path::new("src"), Path::new("src/inner/src"), &[]);

        // Then
        assert!(matches!(moved, Err(FileError::Unfit(..))), "{moved:?}");
        assert_eq!(desk.names("src"), [("main.rs".to_owned(), EntryKind::File, false)]);
    }

    #[test]
    fn given_file_when_copying_it_twice_then_each_copy_has_a_name_of_its_own() {
        // Given
        let desk = desk();
        std::fs::set_permissions(desk.path("src/main.rs"), PermissionsExt::from_mode(0o700)).unwrap();
        let file = Path::new("src/main.rs");

        // When
        let copies = [desk.tree.copy(&desk.root, file).unwrap(), desk.tree.copy(&desk.root, file).unwrap()];

        // Then
        assert_eq!(copies, ["src/main copy.rs", "src/main copy 2.rs"].map(PathBuf::from));
        assert_eq!(desk.text("src/main copy 2.rs"), "fn main() {}\n");
        assert_eq!(desk.path("src/main copy.rs").metadata().unwrap().mode() & 0o777, 0o700);
    }

    #[test]
    fn given_file_with_a_taken_name_when_bringing_it_then_both_are_there() {
        // Given
        let desk = desk();
        let theirs = desk.outside.join("main.rs");
        std::fs::write(&theirs, "theirs").unwrap();
        std::fs::set_permissions(&theirs, PermissionsExt::from_mode(0o750)).unwrap();

        // When
        let brought =
            [(); 2].map(|()| desk.tree.bring(&desk.root, &theirs, Path::new("src"), &AtomicBool::new(false)).unwrap());

        // Then
        assert_eq!(brought, ["src/main copy.rs", "src/main copy 2.rs"].map(|name| (PathBuf::from(name), 0)));
        assert_eq!(
            (desk.text("src/main.rs"), desk.text("src/main copy.rs")),
            ("fn main() {}\n".into(), "theirs".into())
        );
        assert_eq!(desk.path("src/main copy.rs").metadata().unwrap().mode() & 0o777, 0o750);
        assert!(theirs.exists());
        assert_eq!(desk.names("src").len(), 3);
    }

    #[test]
    fn given_folder_with_links_when_bringing_it_then_all_but_the_links_is_there() {
        // Given
        let desk = desk();
        let theirs = desk.outside.join("pictures");
        std::fs::create_dir_all(theirs.join("deep/deeper")).unwrap();
        std::fs::write(theirs.join("deep/deeper/one.png"), "1").unwrap();
        symlink("/etc", theirs.join("deep/etc")).unwrap();
        std::fs::set_permissions(theirs.join("deep"), PermissionsExt::from_mode(0o555)).unwrap();

        // When
        let brought = desk.tree.bring(&desk.root, &theirs, Path::new(""), &AtomicBool::new(false));

        // Then
        assert_eq!(brought, Ok((PathBuf::from("pictures"), 1)));
        assert_eq!(desk.text("pictures/deep/deeper/one.png"), "1");
        assert!(!desk.path("pictures/deep/etc").is_symlink());
        // Otherwise the temporary folder could not be removed.
        std::fs::set_permissions(theirs.join("deep"), PermissionsExt::from_mode(0o755)).unwrap();
    }

    /// As in Orca, src/main/ipc/filesystem/imports/filesystem-import-local-execute-bit.test.ts.
    #[test]
    fn given_read_only_folder_when_bringing_it_then_it_can_be_deleted_again() {
        // Given
        let desk = desk();
        let theirs = desk.outside.join("disc");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::write(theirs.join("one.sh"), "1").unwrap();
        std::fs::set_permissions(theirs.join("one.sh"), PermissionsExt::from_mode(0o555)).unwrap();
        std::fs::set_permissions(&theirs, PermissionsExt::from_mode(0o555)).unwrap();

        // When
        let brought = desk.tree.bring(&desk.root, &theirs, Path::new(""), &AtomicBool::new(false));
        let modes = ["disc", "disc/one.sh"].map(|name| desk.path(name).metadata().unwrap().mode() & 0o777);
        let deleted = desk.tree.delete(&desk.root, Path::new("disc"), &[]);

        // Then
        assert_eq!((brought, modes, deleted), (Ok((PathBuf::from("disc"), 0)), [0o755, 0o755], Ok(())));
        // Otherwise the temporary folder could not be removed.
        std::fs::set_permissions(&theirs, PermissionsExt::from_mode(0o755)).unwrap();
    }

    #[test]
    fn given_user_who_wants_no_more_when_bringing_a_folder_then_nothing_of_it_stays() {
        // Given
        let desk = desk();
        let theirs = desk.outside.join("pictures");
        std::fs::create_dir(&theirs).unwrap();
        std::fs::write(theirs.join("one.png"), "1").unwrap();

        // When
        let brought = desk.tree.bring(&desk.root, &theirs, Path::new("src"), &AtomicBool::new(true));

        // Then
        assert_eq!(brought, Err(FileError::Failed(theirs, "it was stopped".into())));
        assert_eq!(std::fs::read_dir(desk.path("src")).unwrap().count(), 1);
    }

    #[test]
    fn given_copy_that_is_being_made_when_another_one_fails_then_the_first_goes_on_unseen() {
        // Given
        let desk = desk();
        let go_on = AtomicBool::new(false);
        let (first, _) = copy_whole(&desk.path("src/main.rs"), &desk.path("src"), &go_on).unwrap();
        let closed = desk.outside.join("closed.rs");
        std::fs::write(&closed, "mine").unwrap();
        std::fs::set_permissions(&closed, PermissionsExt::from_mode(0o000)).unwrap();

        // When
        let second = copy_whole(&closed, &desk.path("src"), &go_on);

        // Then
        assert!(second.is_err());
        assert_eq!(std::fs::read_to_string(first.path()).unwrap(), "fn main() {}\n");
        assert_eq!(desk.names("src"), [("main.rs".to_owned(), EntryKind::File, false)]);
        let found = desk.tree.names(&desk.root, &[], 100).unwrap().0;
        assert!(found.contains(&PathBuf::from("src/main.rs")), "{found:?}");
        assert!(!found.iter().any(|name| name.display().to_string().contains("killerwhale-copy")), "{found:?}");
    }

    #[test]
    fn given_folder_with_a_file_nobody_can_read_when_bringing_it_then_nothing_of_it_stays() {
        // Given
        let desk = desk();
        let theirs = desk.outside.join("pictures");
        std::fs::create_dir_all(theirs.join("deep")).unwrap();
        std::fs::write(theirs.join("one.png"), "1").unwrap();
        std::fs::write(theirs.join("deep/two.png"), "2").unwrap();
        std::fs::set_permissions(theirs.join("deep/two.png"), PermissionsExt::from_mode(0o000)).unwrap();

        // When
        let brought = desk.tree.bring(&desk.root, &theirs, Path::new("src"), &AtomicBool::new(false));

        // Then
        assert_eq!(brought, Err(FileError::Failed(theirs.join("deep/two.png"), "permission denied".into())));
        assert_eq!(std::fs::read_dir(desk.path("src")).unwrap().count(), 1);
    }

    #[test]
    fn given_what_cannot_be_copied_when_bringing_it_then_it_is_refused_and_nothing_stays() {
        // Given
        let desk = desk();
        let link = desk.outside.join("link");
        symlink("theirs.txt", &link).unwrap();
        std::fs::create_dir(desk.outside.join("folder")).unwrap();
        symlink("folder", desk.outside.join("other")).unwrap();
        let with_slash = desk.outside.join("other/");
        let above = desk.root.as_path().parent().unwrap().to_path_buf();

        // When
        let bring = |from: &Path| desk.tree.bring(&desk.root, from, Path::new("src"), &AtomicBool::new(false));
        let refused =
            [link.as_path(), &with_slash, &above, desk.root.as_path(), Path::new("/"), Path::new("src/main.rs")]
                .map(bring);

        // Then
        assert!(refused.iter().all(|result| matches!(result, Err(FileError::Unfit(..)))), "{refused:?}");
        assert_eq!(std::fs::read_dir(desk.path("src")).unwrap().count(), 1);
    }

    #[test]
    fn given_no_trash_when_putting_a_file_there_then_it_stays() {
        // Given
        let desk = desk();

        // When
        let result = desk.tree.trash(&desk.root, Path::new("src/main.rs"), &[]);

        // Then
        assert_eq!(result, Err(FileError::Failed("src/main.rs".into(), "no trash here".into())));
        assert!(desk.path("src/main.rs").exists());
    }

    #[test]
    fn given_links_to_the_data_of_git_when_changing_things_then_nothing_there_is_touched() {
        // Given
        let desk = desk();
        std::fs::create_dir_all(desk.path("vendor/.git/hooks")).unwrap();
        std::fs::write(desk.path("vendor/.git/config"), "theirs").unwrap();
        symlink("vendor/.git", desk.path("git")).unwrap();
        symlink("vendor/.git/config", desk.path("config")).unwrap();
        let (tree, root) = (&desk.tree, &desk.root);
        let config = Path::new("git/config");

        // When
        let results = [
            desk.write("git/config", "x", None, true).map(drop),
            desk.write("config", "x", None, true).map(drop),
            tree.create(root, Path::new("git/hooks/post-commit"), false),
            tree.create(root, Path::new("git/hooks/deep/one"), false),
            tree.copy(root, config).map(drop),
            tree.bring(root, &desk.path("src/main.rs"), Path::new("git/hooks"), &AtomicBool::new(false)).map(drop),
            tree.bring(root, &desk.path("vendor/.git"), Path::new("src"), &AtomicBool::new(false)).map(drop),
            tree.rename(root, config, Path::new("mine"), &[]),
            tree.rename(root, Path::new("src/main.rs"), Path::new("git/hooks/post-commit"), &[]),
            tree.trash(root, config, &[]),
            tree.delete(root, config, &[]),
            tree.delete(root, Path::new("vendor/.git"), &[]),
        ];

        // Then
        assert!(results.iter().all(|result| matches!(result, Err(FileError::Unfit(..)))), "{results:?}");
        assert_eq!(desk.text("vendor/.git/config"), "theirs");
        assert_eq!(std::fs::read_dir(desk.path("vendor/.git/hooks")).unwrap().count(), 0);
    }

    #[test]
    fn given_link_to_a_folder_around_a_workspace_when_moving_or_deleting_it_then_it_stays() {
        // Given
        let desk = desk();
        std::fs::create_dir_all(desk.path("trees/deep/fix")).unwrap();
        symlink("trees", desk.path("link")).unwrap();
        let keep = [CanonicalPath::new(desk.path("trees/deep/fix")).unwrap()];
        let (tree, root) = (&desk.tree, &desk.root);

        // When
        let results = [
            tree.delete(root, Path::new("link/deep"), &keep),
            tree.delete(root, Path::new("link/deep/fix"), &keep),
            tree.trash(root, Path::new("link/deep"), &keep),
            tree.rename(root, Path::new("link/deep"), Path::new("elsewhere"), &keep),
        ];

        // Then
        assert!(results.iter().all(|result| matches!(result, Err(FileError::Unfit(..)))), "{results:?}");
        assert!(desk.path("trees/deep/fix").is_dir());
    }

    #[test]
    fn given_file_that_has_become_huge_when_saving_then_it_is_not_read_and_stays() {
        // Given
        let desk = desk();
        let file = File::options().write(true).open(desk.path("src/main.rs")).unwrap();
        file.set_len(10 * 1024 * 1024 + 1).unwrap();

        // When
        let saved = desk.write("src/main.rs", "mine", Some("fn main() {}\n"), false);
        let forced = desk.write("src/main.rs", "mine", None, false);

        // Then
        assert!(matches!(saved, Ok(Written::Changed)), "{saved:?}");
        assert!(matches!(forced, Err(FileError::Unfit(..))), "{forced:?}");
        assert_eq!(file.metadata().unwrap().len(), 10_485_761);
    }
}
