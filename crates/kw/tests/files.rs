//! The files of a workspace through a real daemon. Nothing here uses the trash: on macOS it is always that of the user.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use kw_app::api::{FileAnswer, FileAsk, FileState, FolderState, Reply, Request, Seen};
use kw_core::files::Search;
use kw_core::id::WorkspaceId;
use kw_core::text::{Document, Form};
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
