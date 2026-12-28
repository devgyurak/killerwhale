//! The files of a workspace through a real daemon. Nothing here uses the trash: on macOS it is always that of the user.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use kw_app::api::{Caller, FailureKind, FileAnswer, FileAsk, FileName, FileState, FolderState, Reply, Request, Seen};
use kw_core::files::Search;
use kw_core::id::WorkspaceId;
use kw_core::text::{Document, Form};
use kw_core::ui::Draft;
use kw_ipc::{Client, ClientError, Endpoint, WatchStream};
use support::World;

struct Desk {
    world: World,
    id: WorkspaceId,
}

/// A repository with a second worktree inside of it. The workspace is the main one.
fn desk() -> Desk {
    let world = World::new();
    std::fs::write(world.path("app/.git/info/exclude"), "local.toml\n.worktrees/\n").unwrap();
    std::fs::write(world.path("app/local.toml"), "secret = 1\n").unwrap();
    world.git("app", &["worktree", "add", "-q", ".worktrees/fix", "-b", "fix"]);
    world.kw("app", &["project", "add"]);
    let id = owner(&world, "app/packages/web");
    Desk { world, id }
}

fn watch_until_freed(endpoint: &Endpoint, workspace: &WorkspaceId) -> WatchStream {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let opened = Client::connect(endpoint, Caller { session: None, cwd: None })
            .and_then(|client| client.watch(workspace.clone(), vec![PathBuf::new()], Vec::new()));
        match opened {
            Ok(stream) => return stream,
            Err(ClientError::Refused(failure))
                if matches!(failure.kind, FailureKind::Conflict | FailureKind::TooMany | FailureKind::Pending)
                    && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

fn refused_kind(result: Result<WatchStream, ClientError>) -> Option<FailureKind> {
    match result {
        Err(ClientError::Refused(failure)) => Some(failure.kind),
        _ => None,
    }
}

fn watch_folders_until_freed(endpoint: &Endpoint, workspace: &WorkspaceId, folders: Vec<PathBuf>) -> WatchStream {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let opened = Client::connect(endpoint, Caller { session: None, cwd: None })
            .and_then(|client| client.watch(workspace.clone(), folders.clone(), Vec::new()));
        match opened {
            Ok(stream) => return stream,
            Err(ClientError::Refused(failure))
                if matches!(failure.kind, FailureKind::Conflict | FailureKind::TooMany | FailureKind::Pending)
                    && Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(e) => panic!("{e}"),
        }
    }
}

fn owner(world: &World, dir: &str) -> WorkspaceId {
    match world.client().request(&Request::Resolve { dir: world.path(dir) }).unwrap() {
        Reply::Owner(Some(workspace)) => workspace.id,
        other => panic!("{other:?}"),
    }
}

fn seen(path: &str, mark: Option<u64>) -> Seen {
    Seen { path: path.into(), mark }
}

impl Desk {
    fn ask(&self, ask: FileAsk) -> Result<FileAnswer, String> {
        match self.world.client().request(&Request::Files { workspace: self.id.clone(), ask }) {
            Ok(Reply::Files(answer)) => Ok(answer),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    fn look(&self, folder: Seen, file: Seen) -> (FolderState, FileState) {
        match self.ask(FileAsk::Look { folders: vec![folder], files: vec![file] }).unwrap() {
            FileAnswer::Look { mut folders, mut files } => (folders.remove(0), files.remove(0)),
            other => panic!("{other:?}"),
        }
    }

    fn save(&self, path: &str, text: &str, over: Option<u64>) -> Result<FileAnswer, String> {
        self.ask(FileAsk::Save { path: path.into(), text: text.into(), form: Form::default(), over, may_create: false })
    }
}

/// Names, with a sign for those that git ignores.
fn listed(state: &FolderState) -> (Vec<String>, u64) {
    match state {
        FolderState::Entries { entries, mark } => {
            let sign = |is_ignored| if is_ignored { "!" } else { "" };
            (entries.iter().map(|it| format!("{}{}", sign(it.is_ignored), it.name.display())).collect(), *mark)
        }
        other => panic!("{other:?}"),
    }
}

fn opened(state: FileState) -> (Document, u64) {
    match state {
        FileState::Text { document, mark } => (*document, mark),
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_open_file_when_an_agent_writes_it_then_the_next_look_brings_it_and_a_save_does_not_replace_it() {
    // Given
    let desk = desk();
    let path = "packages/web/main.ts";
    let (folder, file) = desk.look(seen("", None), seen(path, None));
    let ((names, folder_mark), (document, mark)) = (listed(&folder), opened(file));

    // When
    let again = desk.look(seen("", Some(folder_mark)), seen(path, Some(mark)));
    std::fs::write(desk.world.path("app").join(path), "of an agent\n").unwrap();
    let refused = desk.save(path, "mine\n", Some(document.stamp)).unwrap();
    let (theirs, _) = opened(desk.look(seen("", None), seen(path, Some(mark))).1);
    let saved = desk.save(path, "mine\n", Some(theirs.stamp)).unwrap();

    // Then
    assert!(names.contains(&"!local.toml".to_owned()) && names.contains(&"packages".to_owned()), "{names:?}");
    assert_eq!(again, (FolderState::Same, FileState::Same));
    assert_eq!((refused, theirs.text.as_str()), (FileAnswer::ChangedMeanwhile, "of an agent\n"));
    assert!(matches!(saved, FileAnswer::Saved { .. }), "{saved:?}");
    assert_eq!(std::fs::read_to_string(desk.world.path("app").join(path)).unwrap(), "mine\n");
}

#[test]
fn given_worktree_in_its_repository_when_finding_files_then_only_its_own_are_offered() {
    // Given
    let desk = desk();
    std::fs::write(desk.world.path("app/.git/info/exclude"), "").unwrap();
    std::fs::write(desk.world.path("app/.worktrees/fix/only-there.ts"), "needle\n").unwrap();
    std::fs::write(desk.world.path("app/packages/web/here.ts"), "needle\n").unwrap();

    // When
    let names = desk.ask(FileAsk::Names).unwrap();
    let found = desk.ask(FileAsk::Search { search: Search { text: "needle".into(), ..Search::default() } }).unwrap();

    // Then
    let (names, found) = (format!("{names:?}"), format!("{found:?}"));
    assert!(names.contains("packages/web/here.ts") && !names.contains("only-there"), "{names}");
    assert!(found.contains("packages/web/here.ts") && !found.contains("only-there"), "{found}");
}

#[test]
fn given_folder_with_a_worktree_in_it_when_moving_or_deleting_it_then_it_is_refused() {
    // Given
    let desk = desk();

    // When
    let results = [
        desk.ask(FileAsk::Delete { path: ".worktrees".into() }),
        desk.ask(FileAsk::Delete { path: ".worktrees/fix".into() }),
        desk.ask(FileAsk::Move { from: ".worktrees".into(), to: "elsewhere".into() }),
        desk.ask(FileAsk::Move { from: "packages/web/main.ts".into(), to: ".git/hooks/post-commit".into() }),
        desk.ask(FileAsk::Delete { path: ".git/config".into() }),
        desk.ask(FileAsk::Delete { path: "".into() }),
        desk.ask(FileAsk::Create { path: ".git/hooks/post-commit".into(), is_folder: false }),
        desk.save(".git/config", "", None).map(|_| FileAnswer::Done),
    ];

    // Then
    assert!(results.iter().all(Result::is_err), "{results:?}");
    assert!(desk.world.path("app/.worktrees/fix/packages/web/main.ts").exists());
    assert!(desk.world.path("app/.git/config").exists());
}

#[test]
fn given_folder_with_a_worktree_in_it_when_deleting_it_in_other_letters_then_the_worktree_stays() {
    // Given
    let desk = desk();

    // When
    let results = [
        desk.ask(FileAsk::Delete { path: ".WORKTREES".into() }),
        desk.ask(FileAsk::Delete { path: ".Worktrees/FIX".into() }),
    ];

    // Then
    assert!(desk.world.path("app/.worktrees/fix/packages/web/main.ts").exists(), "{results:?}");
}

#[test]
fn given_folder_without_git_when_working_with_its_files_then_everything_but_the_grey_works() {
    // Given
    let desk = desk();
    std::fs::create_dir(desk.world.path("notes")).unwrap();
    desk.world.kw("notes", &["project", "add", "--folder"]);
    let desk = Desk { id: owner(&desk.world, "notes"), world: desk.world };

    // When
    desk.ask(FileAsk::Create { path: "a/b.md".into(), is_folder: false }).unwrap();
    desk.ask(FileAsk::Move { from: "a/b.md".into(), to: "c.md".into() }).unwrap();
    let copied = desk.ask(FileAsk::Copy { path: "c.md".into() }).unwrap();
    desk.ask(FileAsk::Delete { path: "a".into() }).unwrap();

    // Then
    assert_eq!(copied, FileAnswer::Copied(kw_app::api::FileName("c copy.md".into())));
    assert_eq!(listed(&desk.look(seen("", None), seen("c.md", None)).0).0, ["c copy.md", "c.md"]);
}

/// Text that somebody typed into a file of this workspace, as the window keeps it.
fn type_into(desk: &Desk, workspace: &WorkspaceId, path: &str) {
    let draft = Draft { path: FileName(path.into()), text: "mine\n".to_owned(), form: Form::default(), over: 1 };
    let Reply::Ui(mut ui) = desk.world.client().request(&Request::Ui).unwrap() else { panic!("no window") };
    ui.files.entry(workspace.clone()).or_default().keep_draft(draft);
    desk.world.client().request(&Request::SaveUi { ui }).unwrap();
}

fn drafts(desk: &Desk, workspace: &WorkspaceId) -> usize {
    match desk.world.client().request(&Request::Ui).unwrap() {
        Reply::Ui(ui) => ui.files.get(workspace).map_or(0, |files| files.drafts.len()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_unsaved_text_when_its_worktree_is_deleted_then_the_user_has_to_say_so_and_an_archive_keeps_it() {
    // Given
    let desk = desk();
    let fix = owner(&desk.world, "app/.worktrees/fix");
    type_into(&desk, &fix, "packages/web/main.ts");

    // When
    let refusal = desk.world.refusal("app", &["worktree", "rm", fix.as_str(), "--delete"]);
    desk.world.kw("app", &["worktree", "rm", fix.as_str()]);

    // Then
    assert!(refusal.contains("--lose unsaved-files"), "{refusal}");
    assert_eq!(drafts(&desk, &fix), 1);
}

#[test]
fn given_unsaved_text_when_its_project_is_taken_off_the_list_then_the_user_has_to_say_so() {
    // Given
    let desk = desk();
    let fix = owner(&desk.world, "app/.worktrees/fix");
    type_into(&desk, &fix, "packages/web/main.ts");

    // When
    let refusal = desk.world.refusal("app", &["project", "rm", "app"]);
    let kept = drafts(&desk, &fix);
    desk.world.kw("app", &["project", "rm", "app", "--lose", "unsaved-files"]);

    // Then
    assert!(refusal.contains("--lose unsaved-files"), "{refusal}");
    assert_eq!(kept, 1);
    assert!(!desk.world.kw("app", &["project", "list"]).contains("app"));
}

#[test]
fn given_unsaved_text_when_git_removes_its_worktree_then_it_stays_until_the_user_gives_it_up() {
    // Given
    let desk = desk();
    let fix = owner(&desk.world, "app/.worktrees/fix");
    type_into(&desk, &fix, "packages/web/main.ts");
    desk.world.git("app", &["worktree", "remove", "--force", ".worktrees/fix"]);

    // When
    desk.world.kw("app", &["project", "refresh", "app"]);
    let refusal = desk.world.refusal("app", &["worktree", "rm", fix.as_str()]);
    let kept = drafts(&desk, &fix);
    desk.world.kw("app", &["worktree", "rm", fix.as_str(), "--lose", "unsaved-files"]);

    // Then
    assert!(refusal.contains("--lose unsaved-files"), "{refusal}");
    assert_eq!(kept, 1);
    assert!(!desk.world.kw("app", &["worktree", "list"]).contains(fix.as_str()));
}

/// The window stores how it looks, as it does after every change. Whatever nobody knows any more is dropped then.
fn window_changes(desk: &Desk) {
    let Reply::Ui(mut ui) = desk.world.client().request(&Request::Ui).unwrap() else { panic!("no window") };
    ui.sidebar_width = Some(333);
    desk.world.client().request(&Request::SaveUi { ui }).unwrap();
}

/// `fix` was removed by git, and `other` was moved into its place, where a terminal works in it.
fn replaced(desk: &Desk) -> (WorkspaceId, WorkspaceId, String) {
    let world = &desk.world;
    world.git("app", &["worktree", "add", "-q", ".worktrees/other", "-b", "other"]);
    world.kw("app", &["project", "refresh", "app"]);
    let (fix, other) = (owner(world, "app/.worktrees/fix"), owner(world, "app/.worktrees/other"));
    type_into(desk, &fix, "packages/web/main.ts");
    world.git("app", &["worktree", "remove", "--force", ".worktrees/fix"]);
    world.git("app", &["worktree", "move", ".worktrees/other", ".worktrees/fix"]);
    world.kw("app", &["project", "refresh", "app"]);
    let web = "app/.worktrees/fix/packages/web";
    let terminal = world.id(web, &["terminal", "create", "--", "sleep", "60"]);
    (fix, other, terminal)
}

#[test]
fn given_unsaved_text_when_another_worktree_takes_the_place_of_its_own_then_it_stays() {
    // Given
    let desk = desk();

    // When
    let (fix, other, _) = replaced(&desk);
    window_changes(&desk);

    // Then
    assert_eq!(owner(&desk.world, "app/.worktrees/fix"), other);
    assert_eq!((drafts(&desk, &fix), drafts(&desk, &other)), (1, 0));
}

#[test]
fn given_another_worktree_in_the_place_of_a_removed_one_when_giving_up_its_text_then_the_other_one_is_not_touched() {
    // Given
    let desk = desk();
    let (fix, other, terminal) = replaced(&desk);
    std::fs::write(desk.world.path("app/.worktrees/fix/new.txt"), "work\n").unwrap();

    // When
    let refusal = desk.world.refusal("app", &["worktree", "rm", fix.as_str()]);
    let lost = ["--lose", "unsaved-files", "--lose", "running", "--lose", "uncommitted", "--lose", "ignored-files"];
    desk.world.kw("app", &[&["worktree", "rm", fix.as_str(), "--delete"], &lost[..]].concat());

    // Then
    let listed = desk.world.kw("app", &["worktree", "list"]);
    let terminals = desk.world.kw("app", &["terminal", "list"]);
    assert!(refusal.contains("--lose unsaved-files") && !refusal.contains("running"), "{refusal}");
    assert_eq!(std::fs::read_to_string(desk.world.path("app/.worktrees/fix/new.txt")).unwrap(), "work\n");
    assert!(listed.contains(other.as_str()) && !listed.contains(fix.as_str()), "{listed}");
    assert!(terminals.lines().any(|line| line.contains(&format!("{terminal}  running"))), "{terminals}");
}

#[test]
fn given_unsaved_text_of_a_removed_worktree_when_an_archive_comes_back_to_its_place_then_both_keep_theirs() {
    // Given
    let desk = desk();
    let first = owner(&desk.world, "app/.worktrees/fix");
    type_into(&desk, &first, "packages/web/main.ts");
    desk.world.kw("app", &["worktree", "rm", first.as_str()]);
    desk.world.git("app", &["worktree", "add", "-q", ".worktrees/fix", "-b", "second"]);
    desk.world.kw("app", &["project", "refresh", "app"]);
    let second = owner(&desk.world, "app/.worktrees/fix");
    type_into(&desk, &second, "packages/web/main.ts");
    desk.world.git("app", &["worktree", "remove", "--force", ".worktrees/fix"]);
    desk.world.kw("app", &["project", "refresh", "app"]);

    // When
    let archive = desk.world.id("app", &["worktree", "archives"]);
    desk.world.kw("app", &["worktree", "restore", &archive]);
    window_changes(&desk);

    // Then
    assert_eq!(owner(&desk.world, "app/.worktrees/fix"), first);
    assert_eq!((drafts(&desk, &first), drafts(&desk, &second)), (1, 1));
}

#[test]
fn given_unsaved_text_in_a_folder_when_its_repository_is_added_then_the_folder_keeps_its_id_and_the_text() {
    // Given
    let world = World::new();
    world.git("app", &["worktree", "add", "-q", "../side", "-b", "side"]);
    world.kw("side", &["project", "add", "--folder"]);
    let side = owner(&world, "side/packages/web");
    let desk = Desk { world, id: side.clone() };
    type_into(&desk, &side, "packages/web/main.ts");

    // When
    desk.world.kw("app", &["project", "add"]);
    window_changes(&desk);

    // Then
    assert_eq!(owner(&desk.world, "side/packages/web"), side);
    assert_eq!(drafts(&desk, &side), 1);
}

#[test]
fn given_links_to_the_data_of_git_and_to_worktrees_when_changing_files_there_then_it_is_refused() {
    // Given
    let desk = desk();
    std::os::unix::fs::symlink(".git", desk.world.path("app/data")).unwrap();
    std::os::unix::fs::symlink(".worktrees", desk.world.path("app/trees")).unwrap();

    // When
    let results = [
        desk.save("data/config", "", None).map(|_| FileAnswer::Done),
        desk.ask(FileAsk::Delete { path: "data/config".into() }),
        desk.ask(FileAsk::Delete { path: "trees/fix".into() }),
        desk.ask(FileAsk::Move { from: "trees/fix".into(), to: "elsewhere".into() }),
    ];

    // Then
    assert!(results.iter().all(Result::is_err), "{results:?}");
    assert!(desk.world.path("app/.worktrees/fix/packages/web/main.ts").exists());
    assert!(desk.world.path("app/.git/config").exists());
}

#[test]
fn given_more_paths_than_the_daemon_allows_when_watching_then_the_refusal_is_too_many() {
    // Given
    let desk = desk();
    (0..65).for_each(|at| {
        std::fs::create_dir(desk.world.path("app").join(format!("many{at}"))).unwrap();
    });
    let folders: Vec<PathBuf> = (0..65).map(|at| PathBuf::from(format!("many{at}"))).collect();

    // When
    let refused = desk.world.client().watch(desk.id.clone(), folders, Vec::new());

    // Then
    assert_eq!(refused_kind(refused), Some(FailureKind::TooMany));
}

#[test]
fn given_more_connections_than_the_daemon_allows_when_watching_then_the_refusal_is_a_conflict() {
    // Given
    let desk = desk();
    let watches: Vec<_> =
        (0..8).map(|_| desk.world.client().watch(desk.id.clone(), vec![PathBuf::new()], Vec::new()).unwrap()).collect();

    // When
    let refused = desk.world.client().watch(desk.id.clone(), vec![PathBuf::new()], Vec::new());

    // Then
    assert_eq!(watches.len(), 8);
    assert_eq!(refused_kind(refused), Some(FailureKind::Conflict));
}

#[test]
fn given_client_that_leaves_its_watch_when_more_open_than_the_daemon_allows_then_the_old_ones_are_freed() {
    // Given
    let desk = desk();
    let endpoint = Endpoint::new(desk.world.path("kw"));

    // When
    (0..70).for_each(|_| drop(watch_until_freed(&endpoint, &desk.id)));

    // Then
    let stream = watch_until_freed(&endpoint, &desk.id);
    drop(stream);
}

#[test]
fn given_client_watching_a_file_when_somebody_writes_it_then_its_path_arrives() {
    // Given
    let desk = desk();
    let mut stream =
        desk.world.client().watch(desk.id.clone(), Vec::new(), vec![PathBuf::from("packages/web/main.ts")]).unwrap();
    stream.wait_at_most(Duration::from_secs(5)).unwrap();

    // When
    std::fs::write(desk.world.path("app/packages/web/main.ts"), "two\n").unwrap();
    let arrived = stream.recv().unwrap();

    // Then
    assert!(
        arrived
            .as_ref()
            .is_some_and(|paths| paths.iter().any(|path| path == std::path::Path::new("packages/web/main.ts"))),
        "{arrived:?}"
    );
}

#[test]
fn given_folders_at_the_limit_when_a_replacement_waits_for_the_old_watch_then_it_opens() {
    // Given
    let desk = desk();
    (0..40).for_each(|at| std::fs::create_dir(desk.world.path("app").join(format!("d{at}"))).unwrap());
    let first: Vec<PathBuf> = (0..40).map(|at| PathBuf::from(format!("d{at}"))).collect();
    let second: Vec<PathBuf> = (0..25).map(|at| PathBuf::from(format!("d{at}"))).collect();
    let endpoint = Endpoint::new(desk.world.path("kw"));
    let old = desk.world.client().watch(desk.id.clone(), first, Vec::new()).unwrap();

    // When
    let refused = desk.world.client().watch(desk.id.clone(), second.clone(), Vec::new());
    drop(old);
    let mut stream = watch_folders_until_freed(&endpoint, &desk.id, second);
    stream.wait_at_most(Duration::from_secs(5)).unwrap();
    std::fs::write(desk.world.path("app/d0/a.txt"), "one\n").unwrap();
    let arrived = stream.recv().unwrap();

    // Then
    assert!(matches!(refused, Err(ClientError::Refused(_))));
    assert!(arrived.as_ref().is_some_and(|paths| paths.iter().any(|path| path.starts_with("d0"))), "{arrived:?}");
}
