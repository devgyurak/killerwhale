//! Going back to how the files were before a turn of an agent, with the real program and a daemon in a temporary home.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use support::World;

const WEB: &str = "kw/worktrees/app/fix/packages/web";
/// Each line that is typed is a turn, which writes it to a file.
const AGENT: &str = r#"#!/bin/sh
tell() { printf '{"hook_event_name":"%s","session_id":"talk-1","prompt":"p"}' "$1" | "$KILLERWHALE_CLI" hook claude >/dev/null; }
tell SessionStart
echo ready
while read -r line; do
  tell UserPromptSubmit
  echo "begun $line"
  if [ "$line" = "background" ]; then
    echo "$line" > main.ts
    printf '{"hook_event_name":"Stop","session_id":"talk-1","background_tasks":[{"id":"bg","status":"running"}]}' | "$KILLERWHALE_CLI" hook claude >/dev/null
    echo "waiting $line"
    continue
  fi
  read -r go
  echo "$line" > main.ts
  echo "$line" > "new-$line.ts"
  tell Stop
  echo "finished $line"
done
"#;

struct Desk {
    world: World,
    terminal: String,
}

impl Desk {
    /// An agent that was started in a subfolder of a linked worktree, where the user has edited a file.
    fn new() -> Self {
        let world = World::new();
        world.tool("claude", AGENT);
        world.kw("app", &["project", "add"]);
        world.kw("app", &["worktree", "create", "fix"]);
        std::fs::write(world.path(WEB).join("main.ts"), "mine\n").unwrap();
        let terminal = world.id(WEB, &["agent", "start", "claude"]);
        world.until_shown(&terminal, "ready");
        Self { world, terminal }
    }

    fn list(&self) -> String {
        self.world.kw(WEB, &["rewind"])
    }

    fn begin(&self, line: &str) {
        self.world.kw("", &["terminal", "send", &self.terminal, line, "--enter"]);
        self.world.until_shown(&self.terminal, &format!("begun {line}"));
    }

    fn end(&self, line: &str) {
        self.world.kw("", &["terminal", "send", &self.terminal, "go", "--enter"]);
        self.world.until_shown(&self.terminal, &format!("finished {line}"));
    }

    /// A whole turn, with what was there before and after it.
    fn turn(&self, line: &str) {
        self.begin(line);
        self.world.until("the files are kept", || self.list().contains("before Claude Code"));
        self.end(line);
        self.world.until("the new files are kept", || self.list().contains("after Claude Code"));
    }

    fn text(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.world.path(WEB).join(name)).ok()
    }
}

#[test]
fn given_turn_of_an_agent_in_a_subfolder_when_going_back_then_the_files_are_as_before_and_it_can_be_undone() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");

    // When
    let preview = desk.world.kw(WEB, &["rewind", "1", "--dry-run"]);
    let untouched = desk.text("main.ts");
    let back = desk.world.kw(WEB, &["rewind", "1"]);
    let before = (desk.text("main.ts"), desk.text("new-theirs.ts"));
    desk.world.kw(WEB, &["rewind", "2"]);

    // Then
    let files = "deleted:\n    packages/web/new-theirs.ts\nrestored:\n    packages/web/main.ts";
    assert_eq!(preview, format!("1 file would be deleted, 1 file would be restored\n{files}"));
    assert_eq!(untouched.as_deref(), Some("theirs\n"));
    assert_eq!(back, format!("1 file deleted, 1 file restored; `kw rewind 2` undoes it\n{files}"));
    assert_eq!(before, (Some("mine\n".to_owned()), None));
    assert_eq!(desk.text("main.ts").as_deref(), Some("theirs\n"));
    assert_eq!(desk.text("new-theirs.ts").as_deref(), Some("theirs\n"));
}

#[test]
fn given_edit_of_the_user_after_the_turn_when_going_back_then_it_is_kept_in_a_checkpoint_of_its_own() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    std::fs::write(desk.world.path(WEB).join("main.ts"), "mine again\n").unwrap();

    // When
    let back = desk.world.kw(WEB, &["rewind", "1"]);
    let list = desk.list();
    desk.world.kw(WEB, &["rewind", "3"]);

    // Then
    assert!(back.contains("`kw rewind 3` undoes it"), "{back}");
    assert!(list.contains("before going back, 1 file"), "{list}");
    assert_eq!(desk.text("main.ts").as_deref(), Some("mine again\n"));
}

#[test]
fn given_file_the_user_has_made_later_when_going_back_then_it_counts_as_deleted_and_comes_back_with_the_undo() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    std::fs::write(desk.world.path(WEB).join("later.txt"), "mine\n").unwrap();

    // When
    let back = desk.world.kw(WEB, &["rewind", "2"]);
    let meanwhile = desk.text("later.txt");
    let undone = desk.world.kw(WEB, &["rewind", "3"]);

    // Then
    assert_eq!(back, "1 file deleted; `kw rewind 3` undoes it\ndeleted:\n    packages/web/later.txt");
    assert_eq!(meanwhile, None);
    assert_eq!(undone.lines().skip(1).collect::<Vec<_>>(), ["restored:", "    packages/web/later.txt"]);
    assert_eq!(desk.text("later.txt").as_deref(), Some("mine\n"));
}

#[test]
fn given_agent_at_work_when_going_back_then_it_is_refused() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    desk.begin("more");

    // When
    let refusal = desk.world.refusal(WEB, &["rewind", "1"]);

    // Then
    assert!(refusal.contains("Claude Code works in this worktree; stop it first"), "{refusal}");
    assert_eq!(desk.text("main.ts").as_deref(), Some("theirs\n"));
}

#[test]
fn given_agent_waiting_for_background_work_when_going_back_then_only_force_does_it() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    desk.world.kw("", &["terminal", "send", &desk.terminal, "background", "--enter"]);
    desk.world.until_shown(&desk.terminal, "waiting background");

    // When
    let refusal = desk.world.refusal(WEB, &["rewind", "1"]);
    let untouched = desk.text("main.ts");
    let back = desk.world.kw(WEB, &["rewind", "1", "--force"]);

    // Then
    assert!(refusal.contains("Claude Code has work in the background in this worktree"), "{refusal}");
    assert_eq!(untouched.as_deref(), Some("background\n"));
    assert!(back.contains("1 file restored"), "{back}");
    assert_eq!(desk.text("main.ts").as_deref(), Some("mine\n"));
}

#[test]
fn given_worktree_that_cannot_be_kept_when_a_turn_ends_then_the_list_says_why() {
    // Given
    let desk = Desk::new();
    desk.world.git("kw/worktrees/app/fix", &["config", "core.sparseCheckout", "true"]);

    // When
    desk.begin("theirs");

    // Then
    let why = "the last turn could not be kept: a sparse checkout has no checkpoints";
    desk.world.until("the reason", || desk.list().contains(why));
}

#[test]
fn given_agent_when_it_wants_to_go_back_then_only_the_user_can() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    let tries = "#!/bin/sh\n\"$KILLERWHALE_CLI\" rewind 1 2>&1; echo tried; read -r line\n";
    desk.world.tool("claude", tries);

    // When
    let terminal = desk.world.id(WEB, &["agent", "start", "claude"]);
    desk.world.until_shown(&terminal, "tried");

    // Then
    desk.world.until_shown(&terminal, "only the user can go back");
    assert_eq!(desk.text("main.ts").as_deref(), Some("theirs\n"));
}

#[test]
fn given_user_who_wants_no_checkpoints_when_an_agent_has_a_turn_then_none_is_kept_and_the_old_ones_are_gone() {
    // Given
    let desk = Desk::new();
    desk.turn("theirs");
    let kept = desk.world.path("kw/checkpoints");
    let was_there = kept.exists();

    // When
    desk.world.kw("", &["rewind", "--keep", "off"]);
    desk.begin("more");
    desk.end("more");

    // Then
    assert_eq!((was_there, kept.exists()), (true, false));
    assert_eq!(desk.list().trim(), "no turn of an agent has been kept here yet");
}
