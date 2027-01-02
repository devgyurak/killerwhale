//! The explorer, the editor, the search, and opening by name, in a window with a disk that the test plays.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gpui::{App, ClipboardItem, Entity, MouseButton, Window};
use kw_app::api::{
    Failure, FailureKind, FileAnswer, FileAsk, FileName, FileState, FolderState, Look, Reply, Request, Seen,
};
use kw_core::buffer::News;
use kw_core::files::{Entry, EntryKind, Found, FoundFile, FoundLine, Names, sort};
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::notes::Note;
use kw_core::source_control::{Area, ChangedFile, WorkingTree};
use kw_core::text::{Document, Form};
use kw_core::ui::{Draft, FilesUi, Side, Ui};
use kw_gui::editor::{FileView, Goal, Reading};
use kw_gui::shell::{CloseTab, OpenPalette, RemoveWorktree, ReopenTab, SaveAll, ToggleSaveAlone};
use kw_gui::store::Connection;
use rstest::rstest;
use support::desk::{Desk, busy, desk_with, desk_with_watching, selected};
use support::{WatchLog, shot, wait_for};

const LOGIN: &str = "use crate::session::Session;\n\n/// Where to go after signing in.\npub fn redirect(session: &Session, wanted: Option<&str>) -> String {\n    match wanted {\n        Some(url) => url.to_owned(),\n        None => \"/\".to_owned(),\n    }\n}\n";

/// The files of the workspace `ws_2`.
#[derive(Default)]
struct Disk {
    files: BTreeMap<PathBuf, String>,
    folders: BTreeSet<PathBuf>,
    has_trash: bool,
    /// Somebody has put something else than text into every file.
    is_binary: bool,
    /// No file is UTF-8.
    is_lossy: bool,
    refuses: bool,
    /// The daemon is older than the window and does not know what it is asked.
    is_unknown: bool,
}

fn number(text: &str) -> u64 {
    text.bytes().fold(7, |sum: u64, byte| sum.wrapping_mul(31).wrapping_add(u64::from(byte)))
}

impl Disk {
    fn put(&mut self, path: &str, text: &str) {
        let path = PathBuf::from(path);
        self.folders.extend(path.ancestors().skip(1).map(Path::to_path_buf));
        self.files.insert(path, text.to_owned());
    }

    fn folder(&self, seen: &Seen) -> FolderState {
        if !self.folders.contains(&seen.path) {
            return FolderState::Missing;
        }
        let is_in = |path: &&PathBuf| path.parent() == Some(&seen.path);
        let entry = |path: &PathBuf, kind| Entry {
            name: path.file_name().unwrap().into(),
            kind,
            is_link: false,
            is_ignored: path.starts_with("target"),
        };
        let folders = self.folders.iter().filter(is_in).map(|path| entry(path, EntryKind::Folder));
        let mut entries: Vec<_> =
            folders.chain(self.files.keys().filter(is_in).map(|path| entry(path, EntryKind::File))).collect();
        sort(&mut entries);
        let mark = number(&format!("{entries:?}"));
        if seen.mark == Some(mark) { FolderState::Same } else { FolderState::Entries { mark, entries } }
    }

    fn file(&self, seen: &Seen) -> FileState {
        let Some(text) = self.files.get(&seen.path) else { return FileState::Missing };
        let (mark, stamp) = (number(text), number(text));
        if seen.mark == Some(mark) {
            return FileState::Same;
        }
        if self.is_binary {
            return FileState::Binary { mark: mark + 1 };
        }
        let document = Document { text: text.clone(), form: Form::default(), stamp, is_lossy: self.is_lossy };
        FileState::Text { mark, document: Box::new(document) }
    }

    fn take(&mut self, path: &Path) {
        self.files.retain(|file, _| !file.starts_with(path));
        self.folders.retain(|folder| !folder.starts_with(path));
    }

    fn found(&self, text: &str) -> Found {
        let line = |(at, line): (usize, &str)| {
            let start = line.find(text)?;
            Some(FoundLine::new(u32::try_from(at).unwrap() + 1, line, &[(start, start + text.len())]))
        };
        let file = |(path, content): (&PathBuf, &String)| {
            let lines: Vec<_> = content.lines().enumerate().filter_map(line).collect();
            (!lines.is_empty()).then(|| FoundFile { path: path.clone(), lines })
        };
        Found { files: self.files.iter().filter_map(file).collect(), cut: None }
    }

    fn answer(&mut self, ask: &FileAsk) -> Result<FileAnswer, Failure> {
        if self.is_unknown {
            return Err(Failure::new(FailureKind::Invalid, "the running daemon does not know this"));
        }
        if self.refuses && !matches!(ask, FileAsk::Look { .. }) {
            return Err(Failure::new(FailureKind::Unavailable, "no space left on the disk"));
        }
        Ok(match ask {
            FileAsk::Look { folders, files } => FileAnswer::Look {
                folders: folders.iter().map(|seen| self.folder(seen)).collect(),
                files: files.iter().map(|seen| self.file(seen)).collect(),
            },
            FileAsk::Names => {
                FileAnswer::Names { names: self.files.keys().cloned().map(FileName).collect(), is_cut: false }
            }
            FileAsk::Search { search } => FileAnswer::Found(self.found(&search.text)),
            FileAsk::Save { path, text, over, may_create, .. } => match self.files.get(path) {
                None if !may_create => FileAnswer::GoneMeanwhile,
                Some(old) if over.is_some_and(|over| over != number(old)) => FileAnswer::ChangedMeanwhile,
                _ => {
                    self.files.insert(path.clone(), text.clone());
                    FileAnswer::Saved { stamp: number(text), mark: number(text) }
                }
            },
            FileAsk::Create { path, is_folder } => {
                if *is_folder {
                    self.folders.insert(path.clone());
                } else {
                    self.put(path.to_str().unwrap(), "");
                }
                FileAnswer::Done
            }
            FileAsk::Copy { path } => {
                let (copy, text) = (path.with_file_name("copy.rs"), self.files[path].clone());
                self.files.insert(copy.clone(), text);
                FileAnswer::Copied(FileName(copy))
            }
            FileAsk::Bring { from, .. } if from.ends_with("bad.png") => {
                return Err(Failure::new(FailureKind::Unavailable, "no space left on the disk"));
            }
            FileAsk::StopBringing => FileAnswer::Done,
            FileAsk::Bring { from, into } => {
                let name = into.join(from.file_name().unwrap());
                self.put(name.to_str().unwrap(), "brought");
                FileAnswer::Brought { name: FileName(name), left_out: usize::from(from.ends_with("links")) }
            }
            FileAsk::Move { from, to } => {
                let there = |path: PathBuf| kw_core::files::moved(&path, from, to).unwrap_or(path);
                self.files = std::mem::take(&mut self.files).into_iter().map(|(p, text)| (there(p), text)).collect();
                self.folders = std::mem::take(&mut self.folders).into_iter().map(there).collect();
                FileAnswer::Done
            }
            FileAsk::Trash { .. } if !self.has_trash => FileAnswer::NoTrash { why: "there is no trash".to_owned() },
            FileAsk::Trash { path } | FileAsk::Delete { path } => {
                self.take(path);
                FileAnswer::Done
            }
        })
    }
}

type Shared = Arc<Mutex<Disk>>;

fn desk_with_backend(ui: Ui, watching: bool) -> (Desk, Shared) {
    let mut disk = Disk { has_trash: true, ..Disk::default() };
    disk.put("crates/web/src/login.rs", LOGIN);
    disk.put("crates/web/src/main.rs", "fn main() {}\n");
    disk.put("docs/login.md", "# Sign in\n");
    disk.put("target/debug/log", "x\n");
    disk.put("README.md", "# Shop\n");
    let disk = Arc::new(Mutex::new(disk));
    let own = disk.clone();
    let changed = ChangedFile {
        path: "crates/web/src/login.rs".into(),
        original: None,
        area: Area::Changes,
        kind: ChangeKind::Modified,
        conflict: None,
        submodule: None,
        lines: None,
        stamp: 1,
        on_disk: 0,
    };
    let tree = WorkingTree { files: vec![changed], ..WorkingTree::default() };
    let answer = move |request: &Request| match request {
        Request::Files { ask, .. } => Some(own.lock().unwrap().answer(ask).map(Reply::Files)),
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree.clone())))),
        _ => None,
    };
    let mut desk = if watching { desk_with_watching(ui, busy(), answer) } else { desk_with(ui, busy(), answer) };
    desk.opened("se_1");
    (desk, disk)
}

fn desk(ui: Ui) -> (Desk, Shared) {
    desk_with_backend(ui, false)
}

fn desk_watching(ui: Ui) -> (Desk, Shared) {
    desk_with_backend(ui, true)
}

fn wait_watching(desk: &mut Desk, path: &str) {
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch", |_| daemon.is_watching(path));
    desk.settle();
}

fn opens_file(entry: &WatchLog, path: &str) -> bool {
    matches!(entry, WatchLog::Opened(_, _, paths) if paths.files.iter().any(|own| own == Path::new(path)))
}

fn look_targets(request: &Request) -> Option<(Vec<Seen>, Vec<Seen>)> {
    match request {
        Request::Files { ask: FileAsk::Look { folders, files }, .. } => Some((folders.clone(), files.clone())),
        _ => None,
    }
}

fn with_files() -> Ui {
    Ui { side: Some(Side::Files), ..selected("ws_2") }
}

fn rows(desk: &Desk) -> Vec<String> {
    let shell = desk.shell();
    shell.read_with(&desk.cx, |shell, cx| shell.explorer().read(cx).labels())
}

fn wait_for_row(desk: &mut Desk, label: &str) {
    let shell = desk.shell();
    wait_for(&mut desk.cx, label, |cx| {
        shell.read_with(cx, |shell, cx| shell.explorer().read(cx).labels()).iter().any(|row| row.trim() == label)
    });
}

/// Opens a file and waits for its text.
fn open(desk: &mut Desk, path: &str) -> Entity<FileView> {
    let shell = desk.shell();
    let window = desk.window.into();
    let view = desk
        .cx
        .update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_file(path.into(), true, None, window, cx);
                shell.file_shown(window, cx).unwrap()
            })
        })
        .unwrap();
    let own = view.clone();
    wait_for(&mut desk.cx, path, |cx| own.read_with(cx, |view, _| !view.is_loading()));
    // These tests are about text. Files with Markdown are shown as readers see them at first.
    let own = view.clone();
    let source = |window: &mut Window, cx: &mut App| {
        own.update(cx, |view, cx| view.read_as(Reading::Source, window, cx));
    };
    desk.cx.update_window(window, |_, window, cx| source(window, cx)).unwrap();
    view
}

fn text(desk: &Desk, view: &Entity<FileView>) -> String {
    view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).text().to_string())
}

fn on_disk(disk: &Shared, path: &str) -> Option<String> {
    disk.lock().unwrap().files.get(Path::new(path)).cloned()
}

fn wait_until_clean(desk: &mut Desk, view: &Entity<FileView>) {
    let own = view.clone();
    wait_for(&mut desk.cx, "the save", |cx| own.read_with(cx, |view, _| !view.is_busy()));
}

/// Somebody else writes the file, and the window hears about it.
fn others_write(desk: &mut Desk, disk: &Shared, path: &str, text: &str) {
    disk.lock().unwrap().put(path, text);
    look(desk);
}

fn look(desk: &mut Desk) {
    let shell = desk.shell();
    desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
    desk.settle();
}

fn look_count(desk: &Desk) -> usize {
    desk.daemon.count(|request| matches!(request, Request::Files { ask: FileAsk::Look { .. }, .. }))
}

fn is_dirty(desk: &Desk, view: &Entity<FileView>) -> bool {
    view.read_with(&desk.cx, |view, _| view.is_dirty())
}

fn drafts(desk: &Desk) -> Vec<String> {
    desk.store.read_with(&desk.cx, |store, _| {
        let files = store.ui.files.get(&WorkspaceId::new("ws_2"));
        files.into_iter().flat_map(|files| &files.drafts).map(|draft| draft.text.clone()).collect()
    })
}

fn saves(desk: &Desk) -> usize {
    let requests = desk.daemon.requests.lock().unwrap();
    requests.iter().filter(|request| matches!(request, Request::Files { ask: FileAsk::Save { .. }, .. })).count()
}

#[test]
fn given_folder_with_only_a_folder_in_it_when_it_is_opened_then_the_chain_opens_at_once() {
    // Given
    let (mut desk, _) = desk(with_files());
    wait_for_row(&mut desk, "crates");

    // When
    desk.press("cmd-shift-e", "ctrl-shift-e");
    desk.press("down", "down");
    desk.press("right", "right");
    wait_for_row(&mut desk, "login.rs");
    shot(&mut desk.cx, desk.window.into(), "explorer");

    // Then
    let expected = ["crates/web/src", "  login.rs", "  main.rs", "docs", "target", "README.md"];
    assert_eq!(rows(&desk), expected);
}

#[test]
fn given_files_of_languages_with_colors_when_listing_them_then_their_icons_have_none() {
    // Given
    let (mut desk, _) = desk(with_files());
    wait_for_row(&mut desk, "crates");
    desk.press("cmd-shift-e", "ctrl-shift-e");
    desk.press("down", "down");
    desk.press("right", "right");
    wait_for_row(&mut desk, "login.rs");

    // When
    let picture = shot(&mut desk.cx, desk.window.into(), "explorer-icons");

    // Then
    // Two pixels for each point: the icons of folders, Rust, and Markdown, left of the names.
    let icons = image::imageops::crop_imm(&picture, 1762, 132, 56, 270).to_image();
    let is_dark = |color: &&image::Rgba<u8>| color.0[..3].iter().all(|part| *part < 130);
    let has_color = |color: &&image::Rgba<u8>| color[0].abs_diff(color[2]) > 40 || color[0].abs_diff(color[1]) > 40;
    assert!(icons.pixels().filter(is_dark).count() > 1000);
    assert_eq!(icons.pixels().filter(has_color).count(), 0);
}

/// The last tool above the panel, at the edge of the window. With wide letters it is on a line below the names.
fn last_tool(picture: &image::RgbaImage) -> (f32, f32) {
    // Two pixels for each point. Above it is the bar of the window.
    let is_dark = |y: &u32| (1148..1162).any(|x| picture.get_pixel(x * 2, *y)[0] < 130);
    let top = (38 * 2..picture.height()).find(is_dark).unwrap();
    (1155.0, top as f32 / 2.0 + 5.0)
}

#[test]
fn given_panel_that_was_made_very_narrow_when_clicking_its_last_tool_then_it_is_there() {
    // Given
    let (mut desk, _) = desk(Ui { side_width: Some(180), ..with_files() });
    wait_for_row(&mut desk, "crates");
    desk.press("cmd-shift-e", "ctrl-shift-e");
    desk.press("down", "down");
    desk.press("right", "right");
    wait_for_row(&mut desk, "login.rs");
    let (x, y) = last_tool(&shot(&mut desk.cx, desk.window.into(), "explorer-narrow"));

    // When
    desk.click(MouseButton::Left, x, y);
    desk.settle();

    // Then
    assert_eq!(rows(&desk), ["crates", "docs", "target", "README.md"]);
}

#[test]
fn given_daemon_that_does_not_know_the_question_when_looking_at_files_then_nobody_waits_for_them() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    disk.lock().unwrap().is_unknown = true;

    // When
    desk.press("cmd-shift-e", "ctrl-shift-e");
    wait_for_row(&mut desk, "the running daemon does not know this");
    open(&mut desk, "README.md");
    disk.lock().unwrap().is_unknown = false;
    look(&mut desk);

    // Then
    wait_for_row(&mut desk, "README.md");
}

#[test]
fn given_file_when_it_is_edited_and_saved_then_the_disk_has_the_text() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let view = open(&mut desk, "crates/web/src/login.rs");

    // When
    desk.write("// new ");
    let was_dirty = is_dirty(&desk, &view);
    shot(&mut desk.cx, desk.window.into(), "editor");
    desk.press("cmd-s", "ctrl-s");
    wait_until_clean(&mut desk, &view);

    // Then
    assert!(was_dirty);
    assert_eq!(on_disk(&disk, "crates/web/src/login.rs"), Some(format!("// new {LOGIN}")));
    assert_eq!(drafts(&desk), Vec::<String>::new());
}

#[test]
fn given_unsaved_text_when_somebody_else_writes_the_file_then_neither_is_lost() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    others_write(&mut desk, &disk, "README.md", "# Theirs\n");
    desk.press("cmd-s", "ctrl-s");
    wait_until(&mut desk, &view, |view| view.news().is_some_and(|news| matches!(news, News::Changed(_))));
    shot(&mut desk.cx, desk.window.into(), "editor-changed");

    // Then
    assert_eq!(text(&desk, &view), "mine # Shop\n");
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("# Theirs\n"));
}

fn wait_until(desk: &mut Desk, view: &Entity<FileView>, is_so: impl Fn(&FileView) -> bool) {
    let own = view.clone();
    wait_for(&mut desk.cx, "the view", |cx| own.read_with(cx, |view, _| is_so(view)));
}

#[test]
fn given_file_that_can_only_be_read_when_somebody_makes_text_of_it_then_that_is_shown_and_not_overwritten() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    disk.lock().unwrap().is_lossy = true;
    let view = open(&mut desk, "README.md");
    shot(&mut desk.cx, desk.window.into(), "editor-lossy");

    // When
    disk.lock().unwrap().is_lossy = false;
    others_write(&mut desk, &disk, "README.md", "# Theirs\n");
    let shown = (text(&desk, &view), is_dirty(&desk, &view));
    desk.does(SaveAll);
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "editor-lossy-no-more");
    desk.write("x");

    // Then
    assert_eq!(shown, ("# Theirs\n".to_owned(), false));
    assert_eq!((on_disk(&disk, "README.md").as_deref(), saves(&desk)), (Some("# Theirs\n"), 0));
    assert!(is_dirty(&desk, &view), "it can be edited now");
}

/// More parts inside of each other than the library for YAML can read. As it is, it would end the whole program.
fn too_deep() -> String {
    "? ".repeat(2_000)
}

#[rstest]
#[case::yaml("deep.yaml", "", "")]
#[case::yaml_in_markdown("deep.md", "```yaml\n", "\n```\n")]
fn given_open_file_when_others_write_more_than_can_be_read_then_it_is_shown_and_undoing_does_no_harm(
    #[case] path: &str,
    #[case] before: &str,
    #[case] after: &str,
) {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    disk.lock().unwrap().put(path, "a: 1\n");
    let view = open(&mut desk, path);
    let deep = format!("{before}{}{after}", too_deep());

    // When
    others_write(&mut desk, &disk, path, &deep);
    desk.pass(1_000);
    let shown = text(&desk, &view);
    others_write(&mut desk, &disk, path, "a: 2\n");
    desk.press("cmd-z", "ctrl-z");

    // Then
    assert_eq!((shown, text(&desk, &view)), (deep.clone(), deep));
}

#[test]
fn given_text_that_had_more_than_can_be_read_when_it_becomes_yaml_then_undoing_does_no_harm() {
    // Given
    let (mut desk, disk) = desk(with_files());
    disk.lock().unwrap().put("docs/deep.txt", "a: 1\n");
    let view = open(&mut desk, "docs/deep.txt");
    others_write(&mut desk, &disk, "docs/deep.txt", &too_deep());
    others_write(&mut desk, &disk, "docs/deep.txt", "a: 2\n");

    // When
    explore(&mut desk, |shell, window, cx| {
        shell.rename_file("docs/deep.txt".into(), "docs/deep.yaml".into(), window, cx);
    });
    desk.press("cmd-z", "ctrl-z");
    desk.pass(1_000);

    // Then
    assert_eq!(desk.tabs()[0], "file docs/deep.yaml");
    assert_eq!(text(&desk, &view), too_deep());
}

#[test]
fn given_open_file_when_pasting_more_than_can_be_read_then_it_is_there() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    disk.lock().unwrap().put("deep.yaml", "a: 1\n");
    let view = open(&mut desk, "deep.yaml");
    desk.cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(too_deep())));

    // When
    desk.press("cmd-v", "ctrl-v");
    desk.settle();

    // Then
    assert_eq!(text(&desk, &view), format!("{}a: 1\n", too_deep()));
}

#[test]
fn given_file_that_became_text_when_undoing_then_the_letters_from_before_do_not_come_back() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    disk.lock().unwrap().is_lossy = true;
    let view = open(&mut desk, "README.md");
    disk.lock().unwrap().is_lossy = false;
    others_write(&mut desk, &disk, "README.md", "# Theirs\n");

    // When
    desk.press("cmd-z", "ctrl-z");
    let undone = (text(&desk, &view), is_dirty(&desk, &view));
    desk.write("mine ");
    desk.press("cmd-z", "ctrl-z");

    // Then
    assert_eq!(undone, ("# Theirs\n".to_owned(), false));
    assert_eq!(text(&desk, &view), "# Theirs\n");
}

/// The daemon keeps how the window looks only while it is told to. Returns the unsaved text it has kept last.
fn forgetful(desk: &Desk, disk: &Shared, is_down: &Arc<AtomicBool>) -> Arc<Mutex<Vec<String>>> {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (own, down, keeps) = (disk.clone(), is_down.clone(), kept.clone());
    desk.answers(move |request| match request {
        Request::Files { ask, .. } => Some(own.lock().unwrap().answer(ask).map(Reply::Files)),
        Request::SaveUi { .. } if down.load(Ordering::SeqCst) => {
            Some(Err(Failure::new(FailureKind::Unavailable, "the disk is full")))
        }
        Request::SaveUi { ui } => {
            let drafts = ui.files.values().flat_map(|files| &files.drafts).map(|draft| draft.text.clone());
            *keeps.lock().unwrap() = drafts.collect();
            None
        }
        _ => None,
    });
    kept
}

fn may_leave(desk: &mut Desk) -> bool {
    let shell = desk.shell();
    let ask = |window: &mut gpui::Window, cx: &mut gpui::App| shell.update(cx, |shell, cx| shell.may_leave(window, cx));
    desk.cx.update_window(desk.window.into(), |_, window, cx| ask(window, cx)).unwrap()
}

#[test]
fn given_unsaved_text_that_the_daemon_did_not_take_when_it_can_again_then_it_gets_it_without_another_letter() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let is_down = Arc::new(AtomicBool::new(true));
    let kept = forgetful(&desk, &disk, &is_down);
    open(&mut desk, "README.md");
    desk.write("mine ");
    desk.pass(600);
    desk.pass(600);
    let before = kept.lock().unwrap().clone();

    // When
    is_down.store(false, Ordering::SeqCst);
    desk.pass(1100);

    // Then
    assert_eq!((before, kept.lock().unwrap().clone()), (Vec::new(), vec!["mine # Shop\n".to_owned()]));
}

#[test]
fn given_unsaved_text_when_the_daemon_does_not_take_it_then_the_window_asks_before_it_goes() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let is_down = Arc::new(AtomicBool::new(true));
    let kept = forgetful(&desk, &disk, &is_down);
    open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    let refused = may_leave(&mut desk);
    desk.press("escape", "escape");
    is_down.store(false, Ordering::SeqCst);
    let taken = may_leave(&mut desk);

    // Then
    assert_eq!((refused, taken), (false, true));
    assert_eq!(kept.lock().unwrap().clone(), ["mine # Shop\n"]);
}

#[rstest]
#[case::commit_message(|ui: &mut Ui, id| drop(ui.messages.insert(id, "fix: it".into())))]
#[case::remark(|ui: &mut Ui, id| {
    let note = Note { path: "a.rs".into(), first: 1, last: 1, text: "why?".into(), unverified: false };
    ui.notes.insert(id, vec![note]);
})]
fn given_words_that_the_daemon_does_not_take_when_the_window_goes_then_it_asks_only_until_they_are_kept(
    #[case] write: fn(&mut Ui, WorkspaceId),
) {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let is_down = Arc::new(AtomicBool::new(true));
    forgetful(&desk, &disk, &is_down);
    let before = may_leave(&mut desk);
    let store = desk.store.clone();
    desk.cx.update(|cx| {
        store.update(cx, |store, cx| {
            write(&mut store.ui, WorkspaceId::new("ws_2"));
            store.save(cx);
        });
    });

    // When
    let refused = may_leave(&mut desk);
    desk.press("escape", "escape");
    is_down.store(false, Ordering::SeqCst);
    let taken = may_leave(&mut desk);

    // Then
    assert_eq!((before, refused, taken), (true, false, true));
}

/// Somebody who never stops for half a second.
fn write_without_a_pause(desk: &mut Desk, letters: &str) {
    for letter in letters.chars() {
        desk.write(&letter.to_string());
        desk.pass(400);
    }
}

#[test]
fn given_somebody_who_types_without_a_pause_when_some_seconds_pass_then_the_daemon_has_the_text() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let kept = forgetful(&desk, &disk, &Arc::new(AtomicBool::new(false)));
    open(&mut desk, "README.md");

    // When
    write_without_a_pause(&mut desk, "abcdefghijkl");

    // Then
    let kept = kept.lock().unwrap().clone();
    assert!(kept.iter().any(|text| text.starts_with("abcdefgh")), "{kept:?}");
}

#[test]
fn given_slow_save_when_the_user_goes_on_typing_and_closes_again_then_the_second_question_stays() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    desk.write("one ");
    let slow = disk.lock().unwrap();
    desk.press("cmd-w", "ctrl-shift-w");
    desk.press("enter", "enter");
    desk.press("escape", "escape");
    desk.write("two ");
    desk.press("cmd-w", "ctrl-shift-w");

    // When
    drop(slow);
    wait_until(&mut desk, &view, |view| view.news().is_some() && !view.is_saving());
    desk.settle();

    // Then
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
    assert_eq!((text(&desk, &view), is_dirty(&desk, &view)), ("one two # Shop\n".to_owned(), true));
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("one # Shop\n"));
}

/// The trash fails, but not before the test says so. Everything else works meanwhile.
fn slow_failing_trash(desk: &Desk, disk: &Shared) -> mpsc::Sender<()> {
    let (own, (fail, failed)) = (disk.clone(), mpsc::channel::<()>());
    let failed = Mutex::new(failed);
    desk.answers(move |request| match request {
        Request::Files { ask: FileAsk::Trash { .. }, .. } => {
            failed.lock().unwrap().recv().unwrap();
            Some(Err(Failure::new(FailureKind::Unavailable, "no space left on the disk")))
        }
        Request::Files { ask, .. } => Some(own.lock().unwrap().answer(ask).map(Reply::Files)),
        _ => None,
    });
    fail
}

#[test]
fn given_file_that_changes_while_it_is_thrown_away_when_that_fails_then_the_new_text_is_shown() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let fail = slow_failing_trash(&desk, &disk);
    let view = open(&mut desk, "README.md");
    let (shell, window) = (desk.shell(), desk.window.into());
    let trash = |window: &mut gpui::Window, cx: &mut gpui::App| {
        shell.update(cx, |shell, cx| shell.trash_file("README.md".into(), window, cx));
    };
    desk.cx.update_window(window, |_, window, cx| trash(window, cx)).unwrap();
    desk.asked("the trash", |request| matches!(request, Request::Files { ask: FileAsk::Trash { .. }, .. }));

    // When
    others_write(&mut desk, &disk, "README.md", "# Theirs\n");
    let meanwhile = text(&desk, &view);
    fail.send(()).unwrap();
    wait_until(&mut desk, &view, |view| !view.is_busy());
    desk.settle();

    // Then
    assert_eq!((meanwhile.as_str(), text(&desk, &view).as_str()), ("# Shop\n", "# Theirs\n"));
}

#[test]
fn given_no_unsaved_text_when_somebody_else_writes_the_file_then_it_is_shown() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");

    // When
    others_write(&mut desk, &disk, "README.md", "# Shop\n\nNew.\n");

    // Then
    assert_eq!(text(&desk, &view), "# Shop\n\nNew.\n");
    assert!(!is_dirty(&desk, &view));
}

#[test]
fn given_unsaved_text_when_its_tab_is_closed_then_the_user_is_asked_and_can_save() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    let asked = desk.tabs();
    shot(&mut desk.cx, desk.window.into(), "unsaved");
    desk.press("enter", "enter");
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the tab to close", |cx| {
        store.read_with(cx, |store, _| store.layout().unwrap().tabs().count() == 2)
    });

    // Then
    assert_eq!(asked, ["file README.md", "se_1", "se_2"]);
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("mine # Shop\n"));
}

#[test]
fn given_disk_that_refuses_when_a_closing_file_is_saved_then_its_tab_stays() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    desk.write("mine ");
    disk.lock().unwrap().refuses = true;

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(desk.tabs(), ["file README.md", "se_1", "se_2"]);
    assert_eq!(text(&desk, &view), "mine # Shop\n");
}

#[test]
fn given_text_that_was_not_saved_when_the_window_starts_again_then_it_is_there() {
    // Given
    let (mut desk, disk) = desk(with_draft("README.md", "mine # Shop\n", "# Shop\n"));

    // When
    let view = open(&mut desk, "README.md");
    let found = text(&desk, &view);
    look(&mut desk);
    desk.press("cmd-s", "ctrl-s");
    wait_until_clean(&mut desk, &view);

    // Then
    assert_eq!(found, "mine # Shop\n");
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("mine # Shop\n"));
}

/// The window knows of unsaved text in a file that nobody has opened since it started.
fn with_draft(path: &str, text: &str, over: &str) -> Ui {
    let draft = Draft { path: FileName(path.into()), text: text.to_owned(), form: Form::default(), over: number(over) };
    let files = FilesUi { drafts: vec![draft], ..FilesUi::default() };
    Ui { files: [(WorkspaceId::new("ws_2"), files)].into(), ..with_files() }
}

fn has_asked(desk: &Desk, wanted: impl Fn(&FileAsk) -> bool) -> bool {
    desk.daemon.asked(|request| matches!(request, Request::Files { ask, .. } if wanted(ask)))
}

fn keeps_draft(request: &Request) -> bool {
    match request {
        Request::SaveUi { ui } => ui.files.values().any(|files| !files.drafts.is_empty()),
        _ => false,
    }
}

#[test]
fn given_typed_text_when_a_moment_has_passed_then_the_daemon_keeps_it() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    open(&mut desk, "README.md");

    // When
    desk.write("mine ");
    desk.pass(600);
    desk.pass(2000);
    desk.asked("the draft", keeps_draft);

    // Then
    assert_eq!(drafts(&desk), ["mine # Shop\n"]);
}

#[test]
fn given_file_that_was_opened_for_a_look_when_another_is_then_it_takes_its_tab() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    peek(&mut desk, "README.md", None);

    // When
    peek(&mut desk, "docs/login.md", None);

    // Then
    assert_eq!(desk.tabs(), ["file docs/login.md", "se_1", "se_2"]);
}

fn peek(desk: &mut Desk, path: &str, goal: Option<Goal>) {
    let (shell, window) = (desk.shell(), desk.window.into());
    desk.cx
        .update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.open_file(path.into(), false, goal, window, cx));
        })
        .unwrap();
    desk.settle();
}

#[test]
fn given_part_of_a_name_with_a_line_when_opening_by_name_then_the_cursor_is_there() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));

    // When
    desk.press("cmd-p", "ctrl-shift-p");
    desk.settle();
    desk.write("login.rs:4:8");
    shot(&mut desk.cx, desk.window.into(), "open-by-name");
    desk.press("enter", "enter");
    let view = open(&mut desk, "crates/web/src/login.rs");
    desk.settle();

    // Then
    let cursor = view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).cursor_position());
    assert_eq!((cursor.line, cursor.character), (3, 7));
}

#[test]
fn given_closed_file_when_opening_it_again_much_later_then_the_cursor_is_where_it_was() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    peek(&mut desk, "crates/web/src/login.rs", Some(Goal { line: 4, part: Some((7, 7)) }));
    desk.press("cmd-w", "ctrl-shift-w");
    open_many(&mut desk, &disk, 20);
    let before = desk.tabs();

    // When
    desk.does(ReopenTab);
    let after = desk.tabs();
    let view = open(&mut desk, "crates/web/src/login.rs");
    desk.settle();

    // Then
    let cursor = view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).cursor_position());
    assert_eq!((cursor.line, cursor.character), (3, 7));
    let own = "file crates/web/src/login.rs".to_owned();
    assert_eq!((before.contains(&own), after.contains(&own)), (false, true));
}

#[test]
fn given_file_closed_before_its_text_was_there_when_opening_it_again_then_the_place_is_shown() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    let (shell, goal) = (desk.shell(), Goal { line: 4, part: Some((7, 7)) });
    let was_loading = desk
        .cx
        .update_window(desk.window.into(), |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_file("crates/web/src/login.rs".into(), true, Some(goal), window, cx);
                shell.file_shown(window, cx).unwrap().read(cx).is_loading()
            })
        })
        .unwrap();
    // The answer waits until the tasks of the window go on, which is after this.
    desk.does(CloseTab);
    let between = desk.tabs();

    // When
    desk.does(ReopenTab);
    let view = open(&mut desk, "crates/web/src/login.rs");
    desk.settle();

    // Then
    let cursor = view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).cursor_position());
    assert_eq!((cursor.line, cursor.character), (3, 7));
    let own = "file crates/web/src/login.rs".to_owned();
    assert_eq!((was_loading, between.contains(&own)), (true, false));
}

/// The first row below the title of the file list, and a place below all rows.
const FIRST_ROW: (f32, f32) = (1000.0, 82.0);
const NO_ROW: (f32, f32) = (1000.0, 600.0);
/// The button beside what is said about the copying.
const STOP: (f32, f32) = (1157.0, 680.0);

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

fn brought(desk: &Desk) -> Vec<(String, String)> {
    let requests = desk.daemon.requests.lock().unwrap();
    let bring = |request: &Request| match request {
        Request::Files { ask: FileAsk::Bring { from, into }, .. } => {
            Some((from.display().to_string(), into.display().to_string()))
        }
        _ => None,
    };
    requests.iter().filter_map(bring).collect()
}

#[test]
fn given_files_from_elsewhere_when_dropping_them_on_a_folder_then_they_are_copied_there_and_the_first_is_shown() {
    // Given
    let (mut desk, disk) = desk(with_files());
    wait_for_row(&mut desk, "crates");

    // When
    desk.drops(&[Path::new("/tmp/a.png"), Path::new("/tmp/b.png")], FIRST_ROW, "drop-on-folder");
    wait_for_row(&mut desk, "a.png");

    // Then
    let expected = [("/tmp/a.png", "crates"), ("/tmp/b.png", "crates")];
    assert_eq!(brought(&desk), expected.map(|(from, into)| (from.to_owned(), into.to_owned())));
    assert_eq!(on_disk(&disk, "crates/b.png").as_deref(), Some("brought"));
    let shown =
        desk.shell().read_with(&desk.cx, |shell, cx| shell.explorer().read(cx).selected().map(Path::to_path_buf));
    assert_eq!((shown, trouble(&desk)), (Some("crates/a.png".into()), None));
}

#[test]
fn given_file_that_cannot_be_copied_when_dropping_it_with_others_below_all_rows_then_they_are_and_it_is_named() {
    // Given
    let (mut desk, disk) = desk(with_files());
    wait_for_row(&mut desk, "crates");

    // When
    desk.drops(&[Path::new("/tmp/bad.png"), Path::new("/tmp/links")], NO_ROW, "drop-on-ground");
    wait_for_row(&mut desk, "links");
    desk.settle();

    // Then
    assert_eq!(on_disk(&disk, "links").as_deref(), Some("brought"));
    let expected =
        "bad.png was not copied: no space left on the disk\nCopied, but one link or other special file was left out";
    assert_eq!(trouble(&desk).as_deref(), Some(expected));
}

/// Copying takes until it is stopped.
fn endless_copies(desk: &Desk, disk: &Shared) {
    let (own, (stop, stopped)) = (disk.clone(), mpsc::channel::<()>());
    let stopped = Mutex::new(stopped);
    desk.answers(move |request| match request {
        Request::Files { ask: FileAsk::Bring { .. }, .. } => {
            stopped.lock().unwrap().recv().unwrap();
            Some(Err(Failure::new(FailureKind::Unavailable, "it was stopped")))
        }
        Request::Files { ask: FileAsk::StopBringing, .. } => {
            stop.send(()).unwrap();
            Some(Ok(Reply::Files(FileAnswer::Done)))
        }
        Request::Files { ask, .. } => Some(own.lock().unwrap().answer(ask).map(Reply::Files)),
        _ => None,
    });
}

/// The first time nothing was copied yet, as when the copy is still on its way.
fn deaf_to_the_first_stop(desk: &Desk, disk: &Shared) {
    let (own, (stop, stopped)) = (disk.clone(), mpsc::channel::<()>());
    let (stopped, asked) = (Mutex::new(stopped), AtomicUsize::new(0));
    desk.answers(move |request| match request {
        Request::Files { ask: FileAsk::Bring { .. }, .. } => {
            stopped.lock().unwrap().recv().unwrap();
            Some(Err(Failure::new(FailureKind::Unavailable, "it was stopped")))
        }
        Request::Files { ask: FileAsk::StopBringing, .. } => {
            if asked.fetch_add(1, Ordering::SeqCst) == 1 {
                stop.send(()).unwrap();
            }
            Some(Ok(Reply::Files(FileAnswer::Done)))
        }
        Request::Files { ask, .. } => Some(own.lock().unwrap().answer(ask).map(Reply::Files)),
        _ => None,
    });
}

#[test]
fn given_files_that_are_copied_when_stopping_then_no_other_is_copied_and_nothing_is_wrong() {
    // Given
    let (mut desk, disk) = desk(with_files());
    wait_for_row(&mut desk, "crates");
    endless_copies(&desk, &disk);
    desk.drops(&[Path::new("/tmp/a.png"), Path::new("/tmp/b.png")], NO_ROW, "drop-on-ground");
    desk.asked("the copy", |request| matches!(request, Request::Files { ask: FileAsk::Bring { .. }, .. }));
    shot(&mut desk.cx, desk.window.into(), "copying");

    // When
    desk.click(MouseButton::Left, STOP.0, STOP.1);
    desk.asked("the end", |request| matches!(request, Request::Files { ask: FileAsk::StopBringing, .. }));
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the copying to end", |cx| {
        shell.read_with(cx, |shell, cx| !shell.explorer().read(cx).is_bringing())
    });
    desk.settle();

    // Then
    assert_eq!(brought(&desk), [("/tmp/a.png".to_owned(), String::new())]);
    assert_eq!(trouble(&desk), None);
}

#[test]
fn given_copy_that_begins_after_it_was_to_stop_when_waiting_then_the_daemon_is_told_again() {
    // Given
    let (mut desk, disk) = desk(with_files());
    wait_for_row(&mut desk, "crates");
    deaf_to_the_first_stop(&desk, &disk);
    desk.drops(&[Path::new("/tmp/a.png")], NO_ROW, "drop-on-ground");
    desk.asked("the copy", |request| matches!(request, Request::Files { ask: FileAsk::Bring { .. }, .. }));

    // When
    desk.click(MouseButton::Left, STOP.0, STOP.1);
    desk.asked("the end", |request| matches!(request, Request::Files { ask: FileAsk::StopBringing, .. }));
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the copying to end", |cx| {
        cx.advance_clock(Duration::from_millis(500));
        shell.read_with(cx, |shell, cx| !shell.explorer().read(cx).is_bringing())
    });

    // Then
    assert_eq!(trouble(&desk), None);
}

#[test]
fn given_closed_folder_when_staying_above_it_with_a_file_then_it_opens() {
    // Given
    let (mut desk, _) = desk(with_files());
    wait_for_row(&mut desk, "crates");
    let before = rows(&desk);

    // When
    desk.hovers(&[Path::new("/tmp/a.png")], FIRST_ROW);
    desk.pass(300);
    let early = rows(&desk);
    desk.pass(300);
    wait_for_row(&mut desk, "login.rs");

    // Then
    assert_eq!(early, before);
    assert!(brought(&desk).is_empty());
}

#[test]
fn given_text_in_two_files_when_searching_then_both_are_listed() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    desk.press("cmd-shift-f", "ctrl-alt-f");

    // When
    desk.write("fn ");
    desk.pass(400);
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the results", |cx| {
        shell.read_with(cx, |shell, cx| shell.finder().read(cx).found().is_some())
    });
    shot(&mut desk.cx, desk.window.into(), "search");

    // Then
    let found = shell.read_with(&desk.cx, |shell, cx| {
        let found = shell.finder().read(cx).found().unwrap();
        found.files.iter().map(|file| file.path.display().to_string()).collect::<Vec<_>>()
    });
    assert_eq!(found, ["crates/web/src/login.rs", "crates/web/src/main.rs"]);
}

fn explore(
    desk: &mut Desk,
    act: impl FnOnce(&mut kw_gui::shell::Shell, &mut gpui::Window, &mut gpui::Context<kw_gui::shell::Shell>),
) {
    let (shell, window) = (desk.shell(), desk.window.into());
    desk.cx.update_window(window, |_, window, cx| shell.update(cx, |shell, cx| act(shell, window, cx))).unwrap();
    desk.settle();
}

#[test]
fn given_open_file_with_unsaved_text_when_its_folder_is_renamed_then_the_tab_and_the_text_follow() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let view = open(&mut desk, "docs/login.md");
    desk.write("mine ");

    // When
    explore(&mut desk, |shell, window, cx| shell.rename_file("docs".into(), "manual".into(), window, cx));
    let tabs = desk.tabs();
    desk.press("cmd-s", "ctrl-s");
    wait_until_clean(&mut desk, &view);

    // Then
    assert_eq!(tabs, ["file manual/login.md", "se_1", "se_2"]);
    assert_eq!(on_disk(&disk, "manual/login.md").as_deref(), Some("mine # Sign in\n"));
    assert_eq!(on_disk(&disk, "docs/login.md"), None);
}

#[test]
fn given_file_when_it_is_put_in_the_trash_then_its_tab_closes() {
    // Given
    let (mut desk, disk) = desk(with_files());
    open(&mut desk, "docs/login.md");
    wait_for_row(&mut desk, "docs");

    // When
    explore(&mut desk, |shell, window, cx| shell.trash_file("docs".into(), window, cx));

    // Then
    assert_eq!(on_disk(&disk, "docs/login.md"), None);
    assert_eq!(desk.tabs(), ["se_1", "se_2"]);
}

#[test]
fn given_no_trash_when_deleting_a_file_then_it_stays_until_the_user_agrees() {
    // Given
    let (mut desk, disk) = desk(with_files());
    disk.lock().unwrap().has_trash = false;
    explore(&mut desk, |shell, window, cx| shell.trash_file("README.md".into(), window, cx));
    desk.asked("the trash", |request| matches!(request, Request::Files { ask: FileAsk::Trash { .. }, .. }));
    desk.settle();
    let before = on_disk(&disk, "README.md");
    shot(&mut desk.cx, desk.window.into(), "delete-forever");

    // When
    desk.pass(500);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(before.as_deref(), Some("# Shop\n"));
    assert_eq!(on_disk(&disk, "README.md"), None);
}

#[test]
fn given_another_dialog_when_the_trash_fails_then_its_keys_do_not_delete_the_file() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let mut slow = disk.lock().unwrap();
    slow.has_trash = false;
    explore(&mut desk, |shell, window, cx| shell.trash_file("README.md".into(), window, cx));
    desk.does(OpenPalette);
    desk.write("nothing has this name");

    // When
    drop(slow);
    desk.asked("the trash", |request| matches!(request, Request::Files { ask: FileAsk::Trash { .. }, .. }));
    desk.settle();
    desk.pass(500);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("# Shop\n"));
}

#[test]
fn given_dialog_when_a_slow_file_arrives_then_what_the_user_types_stays_in_the_dialog() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let slow = disk.lock().unwrap();
    peek(&mut desk, "README.md", Some(Goal { line: 1, part: None }));
    desk.does(OpenPalette);

    // When
    drop(slow);
    let view = open(&mut desk, "README.md");
    desk.write("mine");

    // Then
    assert_eq!(text(&desk, &view), "# Shop\n");
}

#[test]
fn given_unsaved_text_that_cannot_be_saved_when_its_folder_is_deleted_then_nothing_is_deleted() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let view = open(&mut desk, "docs/login.md");
    desk.write("mine ");
    disk.lock().unwrap().refuses = true;

    // When
    explore(&mut desk, |shell, window, cx| shell.trash_file("docs".into(), window, cx));

    // Then
    let was_asked = desk.daemon.asked(|request| matches!(request, Request::Files { ask: FileAsk::Trash { .. }, .. }));
    assert!(!was_asked);
    assert_eq!(text(&desk, &view), "mine # Sign in\n");
}

#[test]
fn given_files_that_save_themselves_when_typing_then_the_disk_gets_it() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    desk.chooses(|settings| settings.edit.saves_alone = true);
    let view = open(&mut desk, "README.md");

    // When
    desk.write("mine ");
    desk.pass(1100);
    wait_until_clean(&mut desk, &view);

    // Then
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("mine # Shop\n"));
}

#[test]
fn given_files_that_save_themselves_when_the_file_was_deleted_then_it_does_not_come_back() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    disk.lock().unwrap().take(Path::new("README.md"));
    look(&mut desk);
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(ToggleSaveAlone), cx)).unwrap();

    // When
    desk.write("mine ");
    desk.pass(1500);

    // Then
    assert_eq!(on_disk(&disk, "README.md"), None);
    assert!(is_dirty(&desk, &view));
    assert_eq!(saves(&desk), 0);
}

#[test]
fn given_unsaved_text_when_its_worktree_is_removed_then_the_user_hears_about_it() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    let window = desk.window.into();
    desk.cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(RemoveWorktree), cx)).unwrap();
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert_eq!(trouble.as_deref(), Some("Save or close 1 unsaved file in fix-login first"));
}

#[test]
fn given_new_name_when_it_is_typed_into_the_explorer_then_the_file_is_there_and_open() {
    // Given
    let (mut desk, disk) = desk(with_files());
    wait_for_row(&mut desk, "docs");
    explore(&mut desk, |shell, window, cx| {
        shell.explorer().clone().update(cx, |explorer, cx| explorer.new_here(false, window, cx))
    });

    // When
    desk.write("notes.txt");
    shot(&mut desk.cx, desk.window.into(), "explorer-new");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(on_disk(&disk, "notes.txt").as_deref(), Some(""));
    assert_eq!(desk.tabs(), ["file notes.txt", "se_1", "se_2"]);
}

#[test]
fn given_names_when_a_file_is_called_like_a_place_then_it_wins() {
    // Given
    let names = Names::new(vec!["a.rs".into(), "a.rs:3".into()]);

    // When
    let (found, goal) = kw_gui::shell::Shell::find_names(&names, "a.rs:3", &[]);

    // Then
    assert_eq!((found[0].clone(), goal), (PathBuf::from("a.rs:3"), None));
}

#[test]
fn given_unsaved_text_of_a_file_nobody_has_opened_yet_when_its_worktree_is_removed_then_the_user_hears_about_it() {
    // Given
    let (mut desk, _) = desk(with_draft("README.md", "mine # Shop\n", "# Shop\n"));

    // When
    desk.does(RemoveWorktree);
    desk.settle();

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string));
    assert_eq!(trouble.as_deref(), Some("Save or close 1 unsaved file in fix-login first"));
}

#[test]
fn given_unsaved_text_of_a_file_nobody_has_opened_yet_when_its_folder_is_renamed_then_the_text_follows() {
    // Given
    let (mut desk, _) = desk(with_draft("docs/login.md", "mine # Sign in\n", "# Sign in\n"));
    wait_for_row(&mut desk, "docs");

    // When
    explore(&mut desk, |shell, window, cx| shell.rename_file("docs".into(), "manual".into(), window, cx));
    let view = open(&mut desk, "manual/login.md");

    // Then
    assert_eq!(text(&desk, &view), "mine # Sign in\n");
}

#[test]
fn given_unsaved_text_when_the_window_closes_without_a_daemon_then_the_user_is_asked() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    open(&mut desk, "README.md");
    desk.write("mine ");
    let may_leave = |desk: &mut Desk| {
        let (shell, window) = (desk.shell(), desk.window.into());
        let leave =
            |window: &mut gpui::Window, cx: &mut gpui::App| shell.update(cx, |shell, cx| shell.may_leave(window, cx));
        desk.cx.update_window(window, |_, window, cx| leave(window, cx)).unwrap()
    };
    let with_daemon = may_leave(&mut desk);

    // When
    desk.states = std::sync::mpsc::channel().0;
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the end of the connection", |cx| {
        store.read_with(cx, |store, _| matches!(store.connection, Connection::Lost(_)))
    });
    let without = may_leave(&mut desk);

    // Then
    assert!(with_daemon);
    assert!(!without);
}

fn open_many(desk: &mut Desk, disk: &Shared, count: usize) {
    for number in 0..count {
        let name = format!("many/{number}.txt");
        disk.lock().unwrap().put(&name, "x\n");
        open(desk, &name);
    }
}

#[test]
fn given_unsaved_text_when_many_other_files_are_opened_then_it_is_still_there() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let before = open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    open_many(&mut desk, &disk, 20);
    let after = open(&mut desk, "README.md");

    // Then
    assert_eq!(text(&desk, &after), "mine # Shop\n");
    assert_eq!(before, after, "what can be undone is gone");
}

#[test]
fn given_two_files_with_unsaved_text_when_saving_all_then_both_are_on_the_disk() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let first = open(&mut desk, "README.md");
    desk.write("one ");
    let second = open(&mut desk, "docs/login.md");
    desk.write("two ");

    // When
    desk.does(SaveAll);
    wait_until_clean(&mut desk, &first);
    wait_until_clean(&mut desk, &second);

    // Then
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("one # Shop\n"));
    assert_eq!(on_disk(&disk, "docs/login.md").as_deref(), Some("two # Sign in\n"));
}

#[test]
fn given_unsaved_text_when_the_file_becomes_binary_then_the_text_stays() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    desk.write("mine ");

    // When
    disk.lock().unwrap().is_binary = true;
    others_write(&mut desk, &disk, "README.md", "PNG");

    // Then
    assert!(is_dirty(&desk, &view));
    assert_eq!(text(&desk, &view), "mine # Shop\n");
}

#[test]
fn given_save_that_takes_long_when_saving_again_then_the_disk_gets_the_newest_text() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    let slow = disk.lock().unwrap();
    desk.write("one ");
    desk.press("cmd-s", "ctrl-s");
    desk.asked("the first save", |request| matches!(request, Request::Files { ask: FileAsk::Save { .. }, .. }));

    // When
    desk.write("two ");
    desk.press("cmd-s", "ctrl-s");
    desk.settle();
    let saves_at_once = saves(&desk);
    drop(slow);
    wait_until_clean(&mut desk, &view);

    // Then
    assert_eq!(saves_at_once, 1);
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("one two # Shop\n"));
}

#[test]
fn given_save_that_takes_long_when_the_folder_is_renamed_then_the_file_is_only_in_the_new_place() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let view = open(&mut desk, "docs/login.md");
    let slow = disk.lock().unwrap();
    desk.write("mine ");
    desk.press("cmd-s", "ctrl-s");
    desk.asked("the save", |request| matches!(request, Request::Files { ask: FileAsk::Save { .. }, .. }));

    // When
    explore(&mut desk, |shell, window, cx| shell.rename_file("docs".into(), "manual".into(), window, cx));
    desk.settle();
    let moved_at_once = has_asked(&desk, |ask| matches!(ask, FileAsk::Move { .. }));
    drop(slow);
    desk.asked("the move", |request| matches!(request, Request::Files { ask: FileAsk::Move { .. }, .. }));
    wait_until_clean(&mut desk, &view);

    // Then
    assert!(!moved_at_once);
    assert_eq!(on_disk(&disk, "manual/login.md").as_deref(), Some("mine # Sign in\n"));
    assert_eq!(on_disk(&disk, "docs/login.md"), None);
}

#[test]
fn given_file_on_its_way_to_the_trash_when_typing_in_it_then_nothing_is_written_and_the_tab_stays() {
    // Given
    let (mut desk, disk) = desk(with_files());
    let view = open(&mut desk, "README.md");
    let slow = disk.lock().unwrap();
    explore(&mut desk, |shell, window, cx| shell.trash_file("README.md".into(), window, cx));
    desk.asked("the trash", |request| matches!(request, Request::Files { ask: FileAsk::Trash { .. }, .. }));

    // When
    desk.write("mine ");
    desk.press("cmd-s", "ctrl-s");
    desk.settle();
    let saves_meanwhile = saves(&desk);
    drop(slow);
    wait_until_clean(&mut desk, &view);

    // Then
    assert_eq!(saves_meanwhile, 0);
    assert_eq!(desk.tabs(), ["file README.md", "se_1", "se_2"]);
    assert_eq!(on_disk(&disk, "README.md").as_deref(), Some("mine # Shop\n"));
}

#[test]
fn given_watched_folder_when_a_file_is_added_then_it_is_shown_before_the_poll_time() {
    // Given
    let (mut desk, disk) = desk_watching(with_files());
    wait_for_row(&mut desk, "crates");
    wait_watching(&mut desk, "");

    let before = look_count(&desk);

    // When
    disk.lock().unwrap().put("new.md", "# New\n");
    let sent = desk.daemon.change_watch(&[""]);
    desk.pass_until("the watch event", |desk| look_count(desk) > before);

    // Then
    wait_for_row(&mut desk, "new.md");
    assert!(sent);
}

#[test]
fn given_watched_file_when_another_writes_it_then_the_text_is_shown_before_the_poll_time() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");

    let before = look_count(&desk);

    // When
    disk.lock().unwrap().put("README.md", "# Shop\n\nNew.\n");
    let sent = desk.daemon.change_watch(&["README.md"]);
    desk.pass_until("the watch event", |desk| look_count(desk) > before);

    // Then
    let own = view.clone();
    wait_for(&mut desk.cx, "the watch event", |cx| {
        own.read_with(cx, |view, cx| view.editor().is_some_and(|editor| editor.read(cx).text() == "# Shop\n\nNew.\n"))
    });
    assert!(sent);
}

#[test]
fn given_daemon_that_does_not_know_watches_when_the_poll_time_comes_then_the_file_still_changes() {
    // Given
    let (mut desk, disk) = desk(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    disk.lock().unwrap().put("README.md", "# Theirs\n");

    // When
    desk.pass_until_up_to("the poll", 2_100, |desk| {
        view.read_with(&desk.cx, |view, cx| view.editor().is_some_and(|editor| editor.read(cx).text() == "# Theirs\n"))
    });

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().is_some());
    assert!(!trouble);
}

#[test]
fn given_daemon_that_refuses_watches_when_the_poll_time_comes_then_the_file_still_changes() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    *desk.daemon.watch_refusal.lock().unwrap() =
        Some(Failure::new(FailureKind::Unavailable, "no space left on the disk"));
    let view = open(&mut desk, "README.md");
    disk.lock().unwrap().put("README.md", "# Theirs\n");

    // When
    desk.pass_until_up_to("the poll", 2_100, |desk| {
        view.read_with(&desk.cx, |view, cx| view.editor().is_some_and(|editor| editor.read(cx).text() == "# Theirs\n"))
    });

    // Then
    let trouble = desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().is_some());
    assert!(!trouble);
}

#[test]
fn given_watch_that_ends_when_the_poll_time_comes_then_the_file_still_changes() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    let sent = desk.daemon.close_watch();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch to close", |_| daemon.open_watches() == 0);

    // When
    disk.lock().unwrap().put("README.md", "# Theirs\n");
    desk.pass_until_up_to("the poll", 2_100, |desk| {
        view.read_with(&desk.cx, |view, cx| view.editor().is_some_and(|editor| editor.read(cx).text() == "# Theirs\n"))
    });

    // Then
    assert!(sent);
}

#[test]
fn given_one_watched_file_when_another_is_opened_then_the_new_watch_opens_before_the_old_closes() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");

    // When
    open(&mut desk, "docs/login.md");
    wait_watching(&mut desk, "docs/login.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the old watch to close", |_| daemon.open_watches() == 1);

    // Then
    let log = desk.daemon.watch_log();
    let first = log.iter().position(|entry| matches!(entry, WatchLog::Opened(_, _, _))).unwrap();
    let second = log.iter().position(|entry| opens_file(entry, "docs/login.md")).unwrap();
    let closed = log.iter().position(|entry| matches!(entry, WatchLog::Closed(_))).unwrap();
    assert!(first < second && second < closed, "{log:?}");
}

#[test]
fn given_watched_file_when_its_tab_closes_then_its_watch_ends() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");

    // When
    desk.press("cmd-w", "ctrl-shift-w");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch to end", |_| daemon.open_watches() == 0);

    // Then
    let log = desk.daemon.watch_log();
    assert!(log.iter().any(|entry| matches!(entry, WatchLog::Closed(_))), "{log:?}");
}

#[test]
fn given_watched_folder_when_the_explorer_closes_then_its_watch_ends() {
    // Given
    let (mut desk, _) = desk_watching(with_files());
    wait_for_row(&mut desk, "crates");
    wait_watching(&mut desk, "");

    // When
    desk.press("cmd-shift-e", "ctrl-shift-e");
    desk.press("cmd-shift-e", "ctrl-shift-e");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch to end", |_| daemon.open_watches() == 0);

    // Then
    let log = desk.daemon.watch_log();
    assert!(log.iter().any(|entry| matches!(entry, WatchLog::Closed(_))), "{log:?}");
}

#[test]
fn given_watch_when_nothing_reports_a_change_then_it_still_looks_every_thirty_seconds() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    let view = open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    disk.lock().unwrap().put("README.md", "# Later\n");

    // When
    desk.pass(29_000);
    let still = text(&desk, &view);
    desk.pass(1_500);

    // Then
    let own = view.clone();
    wait_for(&mut desk.cx, "the sweep", |cx| {
        own.read_with(cx, |view, cx| view.editor().is_some_and(|editor| editor.read(cx).text() == "# Later\n"))
    });
    assert_eq!(still, "# Shop\n");
}

#[test]
fn given_replacement_watch_over_the_limit_when_the_old_closes_then_it_opens_the_new_one() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    desk.daemon.watch_limit.store(1, Ordering::SeqCst);
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");

    // When
    open(&mut desk, "docs/login.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the old watch to close", |_| daemon.open_watches() == 0);
    desk.pass(600);

    // Then
    wait_watching(&mut desk, "docs/login.md");
    assert_eq!(desk.daemon.open_watches(), 1);
}

#[test]
fn given_watch_that_closed_when_time_passes_then_it_opens_again() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    let sent = desk.daemon.close_watch();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch to close", |_| daemon.open_watches() == 0);

    // When
    desk.pass(1_100);

    // Then
    wait_for(&mut desk.cx, "the watch to open again", |_| {
        daemon.open_watches() == 1 && daemon.is_watching("README.md")
    });
    assert!(sent);
}

#[test]
fn given_two_open_files_when_one_changes_then_only_that_file_is_looked_at() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    open(&mut desk, "docs/login.md");
    wait_watching(&mut desk, "docs/login.md");
    desk.settle();
    let before = look_count(&desk);

    // When
    disk.lock().unwrap().put("docs/login.md", "# Sign in again\n");
    let sent = desk.daemon.change_watch(&["docs/login.md"]);
    desk.pass_until("the look", |desk| look_count(desk) > before);

    // Then
    let requests = desk.daemon.requests.lock().unwrap();
    let last = requests.iter().rev().find_map(look_targets).unwrap();
    assert!(sent);
    assert!(last.0.is_empty(), "{last:?}");
    assert_eq!(last.1.iter().map(|seen| seen.path.clone()).collect::<Vec<_>>(), vec![PathBuf::from("docs/login.md")]);
}

#[test]
fn given_watched_file_when_the_workspace_folder_changes_then_the_watch_opens_again() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    let opens = |log: &[WatchLog]| log.iter().filter(|entry| matches!(entry, WatchLog::Opened(_, _, _))).count();
    let before = opens(&desk.daemon.watch_log());
    let mut moved = busy();
    moved["workspaces"][1]["path"] = serde_json::json!("/code/shop-fix-login-moved");

    // When
    desk.learns(moved);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the new watch", |_| opens(&daemon.watch_log()) > before && daemon.open_watches() == 1);

    // Then
    assert_eq!(opens(&desk.daemon.watch_log()), before + 1);
    assert!(desk.daemon.is_watching("README.md"));
}

fn time_out_while_looking(desk: &Desk) {
    desk.answers(|request| match request {
        Request::Files { ask: FileAsk::Look { .. }, .. } => {
            Some(Err(Failure::new(FailureKind::Timeout, "the request took too long")))
        }
        _ => None,
    });
}

#[test]
fn given_look_that_times_out_when_a_file_has_no_content_yet_then_the_file_stops_loading_with_why() {
    // Given
    let (mut desk, _) = desk(selected("ws_2"));
    time_out_while_looking(&desk);

    // When
    let view = open(&mut desk, "README.md");
    let looks =
        |desk: &Desk| desk.daemon.count(|request| matches!(request, Request::Files { ask: FileAsk::Look { .. }, .. }));
    let asked = looks(&desk);
    desk.pass(1_000);
    let within_pause = looks(&desk);
    desk.pass_until_up_to("the retry", 2_100, |desk| looks(desk) > asked);

    // Then
    assert!(view.read_with(&desk.cx, |view, _| !view.is_loading() && view.editor().is_none()));
    assert_eq!(within_pause, asked);
}

fn refuse_watch_as_permanent(desk: &Desk) {
    *desk.daemon.watch_refusal.lock().unwrap() =
        Some(Failure::new(FailureKind::Invalid, "this path leads outside the workspace"));
}

#[test]
fn given_watch_refused_as_permanent_when_time_passes_then_it_is_not_asked_again() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    refuse_watch_as_permanent(&desk);
    open(&mut desk, "README.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the watch attempt", |_| daemon.watch_attempts() > 0);
    let before = daemon.watch_attempts();

    // When
    desk.pass(5_000);

    // Then
    assert_eq!(daemon.watch_attempts(), before);
}

fn refuse_watch_until_the_path_works(desk: &Desk) {
    *desk.daemon.watch_refusal.lock().unwrap() =
        Some(Failure::new(FailureKind::Unavailable, "the path currently leads outside the workspace"));
}

#[test]
fn given_watch_refused_for_now_when_the_path_works_again_then_it_opens_without_new_targets() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    refuse_watch_until_the_path_works(&desk);
    open(&mut desk, "README.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the refused watch", |_| daemon.watch_attempts() > 0);
    *desk.daemon.watch_refusal.lock().unwrap() = None;

    // When
    desk.pass(1_100);

    // Then
    wait_for(&mut desk.cx, "the watch again", |_| daemon.open_watches() == 1 && daemon.is_watching("README.md"));
}

fn time_out_watch_until_the_daemon_works(desk: &Desk) {
    *desk.daemon.watch_refusal.lock().unwrap() = Some(Failure::new(FailureKind::Timeout, "the watch took too long"));
}

fn refuse_watch_while_the_folder_is_gone(desk: &Desk) {
    *desk.daemon.watch_refusal.lock().unwrap() =
        Some(Failure::new(FailureKind::NotFound, "the folder of the workspace is gone"));
}

#[test]
fn given_watch_refused_while_the_folder_is_gone_when_it_returns_then_it_opens_without_new_targets() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    refuse_watch_while_the_folder_is_gone(&desk);
    open(&mut desk, "README.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the refused watch", |_| daemon.watch_attempts() > 0);
    *desk.daemon.watch_refusal.lock().unwrap() = None;

    // When
    desk.pass(1_100);

    // Then
    wait_for(&mut desk.cx, "the watch again", |_| daemon.open_watches() == 1 && daemon.is_watching("README.md"));
}

#[test]
fn given_watch_that_leaves_out_a_file_when_another_is_watched_then_only_that_file_is_polled() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    *desk.daemon.watch_dropped.lock().unwrap() =
        kw_app::ports::WatchPaths { folders: vec![], files: vec![PathBuf::from("README.md")] };
    let view = open(&mut desk, "README.md");
    open(&mut desk, "docs/login.md");
    wait_watching(&mut desk, "docs/login.md");
    assert!(desk.daemon.is_watching("docs/login.md"));
    assert!(!desk.daemon.is_watching("README.md"));
    let before = look_count(&desk);

    // When
    disk.lock().unwrap().put("README.md", "# Shop\n\nNew.\n");
    desk.pass_until_up_to("the poll", 2_100, |desk| text(desk, &view) == "# Shop\n\nNew.\n");

    // Then
    assert!(look_count(&desk) > before);
    let requests = desk.daemon.requests.lock().unwrap();
    let last = requests.iter().rev().find_map(look_targets).unwrap();
    assert_eq!(last.0, Vec::new());
    assert_eq!(last.1.iter().map(|seen| seen.path.clone()).collect::<Vec<_>>(), vec![PathBuf::from("README.md")]);
}

fn send_watch_events(desk: &mut Desk, count: usize) {
    for _ in 0..count {
        assert!(desk.daemon.change_watch(&["docs/login.md"]));
        desk.pass(1_000);
    }
}

#[test]
fn given_left_out_file_when_watch_events_keep_coming_then_it_is_still_polled_every_couple_of_seconds() {
    // Given
    let (mut desk, disk) = desk_watching(selected("ws_2"));
    *desk.daemon.watch_dropped.lock().unwrap() =
        kw_app::ports::WatchPaths { folders: vec![], files: vec![PathBuf::from("README.md")] };
    let view = open(&mut desk, "README.md");
    open(&mut desk, "docs/login.md");
    wait_watching(&mut desk, "docs/login.md");
    disk.lock().unwrap().put("README.md", "# Shop\n\nNew.\n");

    // When
    send_watch_events(&mut desk, 4);

    // Then
    assert_eq!(text(&desk, &view), "# Shop\n\nNew.\n");
}

fn looked_at(daemon: &support::FakeDaemon, workspace: &str) -> bool {
    daemon.requests.lock().unwrap().iter().any(|request| match request {
        Request::Files { workspace: own, ask: FileAsk::Look { .. }, .. } => own.as_str() == workspace,
        _ => false,
    })
}

#[test]
fn given_look_waiting_in_one_workspace_when_another_is_selected_then_the_other_is_looked_at_at_once() {
    // Given
    let (mut desk, _) = desk_watching(with_files());
    let (release, wait) = mpsc::channel();
    *desk.daemon.look_gate.lock().unwrap() = Some(wait);
    let shell = desk.shell();
    desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the held look", |_| daemon.look_blocked.load(Ordering::SeqCst));

    // When
    desk.store.update(&mut desk.cx, |store, cx| store.select(&WorkspaceId::new("ws_4"), cx));
    let own = daemon.clone();
    wait_for(&mut desk.cx, "the other workspace", |_| looked_at(&own, "ws_4"));
    let conflicts = daemon.look_conflicts.load(Ordering::SeqCst);

    // Then
    assert_eq!(conflicts, 0);
    release.send(()).unwrap();
}

fn looks_of(daemon: &support::FakeDaemon) -> usize {
    daemon.count(|request| matches!(request, Request::Files { ask: FileAsk::Look { .. }, .. }))
}

fn request_looks(desk: &mut Desk, count: usize) {
    let shell = desk.shell();
    for _ in 0..count {
        desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
    }
}

#[test]
fn given_look_when_called_many_times_while_one_is_running_then_only_one_more_look_follows() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    desk.settle();
    let before = look_count(&desk);
    let (release, wait) = mpsc::channel();
    *desk.daemon.look_gate.lock().unwrap() = Some(wait);
    request_looks(&mut desk, 1);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the held look", |_| daemon.look_blocked.load(Ordering::SeqCst));

    // When
    request_looks(&mut desk, 5);
    release.send(()).unwrap();
    wait_for(&mut desk.cx, "the follow-up look", |_| looks_of(&daemon) >= before + 2);
    desk.pass(100);

    // Then
    assert_eq!(looks_of(&daemon), before + 2);
    assert_eq!(daemon.look_conflicts.load(Ordering::SeqCst), 0);
}

#[test]
fn given_look_stuck_on_one_file_when_another_file_is_opened_then_it_loads_without_waiting() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    open(&mut desk, "README.md");
    wait_watching(&mut desk, "README.md");
    desk.settle();
    let (release, wait) = mpsc::channel();
    *desk.daemon.look_gate.lock().unwrap() = Some(wait);
    let shell = desk.shell();
    desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the stuck look", |_| daemon.look_blocked.load(Ordering::SeqCst));

    // When
    let view = open(&mut desk, "docs/login.md");
    let shown = text(&desk, &view);
    release.send(()).unwrap();

    // Then
    assert_eq!(shown, "# Sign in\n");
    assert_eq!(daemon.look_conflicts.load(Ordering::SeqCst), 0);
}

#[test]
fn given_look_still_running_when_the_watch_opens_then_no_second_look_is_refused_or_shown_as_an_error() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    let (release, wait) = mpsc::channel();
    *desk.daemon.look_gate.lock().unwrap() = Some(wait);
    let shell = desk.shell();
    let window = desk.window.into();
    let view = desk
        .cx
        .update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_file("README.md".into(), true, None, window, cx);
                shell.file_shown(window, cx).unwrap()
            })
        })
        .unwrap();
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the held look", |_| daemon.look_blocked.load(Ordering::SeqCst));

    // When
    wait_for(&mut desk.cx, "the watch", |_| daemon.open_watches() == 1 && daemon.is_watching("README.md"));
    let conflicts = daemon.look_conflicts.load(Ordering::SeqCst);
    release.send(()).unwrap();
    let own = view.clone();
    wait_for(&mut desk.cx, "the file", |cx| own.read_with(cx, |view, _| view.editor().is_some()));

    // Then
    assert_eq!(conflicts, 0);
    assert_eq!(daemon.look_conflicts.load(Ordering::SeqCst), 0);
    assert!(!view.read_with(&desk.cx, |view, _| view.is_loading()));
}

#[test]
fn given_watch_that_times_out_when_the_daemon_works_again_then_it_opens_without_new_targets() {
    // Given
    let (mut desk, _) = desk_watching(selected("ws_2"));
    time_out_watch_until_the_daemon_works(&desk);
    open(&mut desk, "README.md");
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the timed out watch", |_| daemon.watch_attempts() > 0);
    *desk.daemon.watch_refusal.lock().unwrap() = None;

    // When
    desk.pass(1_100);

    // Then
    wait_for(&mut desk.cx, "the watch again", |_| daemon.open_watches() == 1 && daemon.is_watching("README.md"));
}
