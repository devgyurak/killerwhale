//! Draws the pictures that the film of the README and the site is cut from: the window itself, without a screen, with
//! a made-up project. How to make the film from them: `docs/architecture.md`, "Site".
//!
//! `cargo run -p kw-gui --example film -- <folder>`

#![allow(clippy::unwrap_used, clippy::print_stdout, reason = "a tool for developers")]

#[path = "../tests/support/mod.rs"]
mod support;

use std::path::PathBuf;

use kw_app::api::{Failure, Look, Reply, Request};
use kw_core::absence::Sign;
use kw_core::agent::AgentKind;
use kw_core::classes::{
    Amount, Change, Class, ClassAnswer, ClassChange, ClassChanges, ClassKind, ClassReport, Member, MemberChange,
    MemberKind, Place, Relation, RelationChange, RelationKind, Visibility,
};
use kw_core::radar::MergeOrder;
use kw_core::source_control::{ChangeSet, Comparison, Content, Versions, WorkingTree};
use kw_core::ui::Ui;
use kw_gui::link::Output;
use kw_gui::shell::{ReviewChanges, SelectWorkspace, ShowAllWorktrees, ShowNews, ShowTurns};
use kw_gui::theme::{self, Palette};
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with, selected};
use support::wait_for;

const FILE: &str = "packages/web/login.ts";
const BEFORE: &str = "import { Session } from \"./session\";\n\nexport class Login {\n  constructor(private session: Session) {}\n\n  redirect(wanted?: string): string {\n    return wanted ?? \"/\";\n  }\n}\n";
const AFTER: &str = "import { Session } from \"./session\";\nimport { SameSite } from \"./same-site\";\n\nexport class Login {\n  private rule = new SameSite();\n\n  constructor(private session: Session) {}\n\n  redirect(wanted?: string): string {\n    return wanted && this.rule.allows(wanted) ? wanted : \"/\";\n  }\n\n  leave(): void {\n    this.session.clear();\n  }\n}\n";
const BASE: &str = "refs/remotes/origin/main";
/// How long the user was away, in minutes.
const AWAY: u64 = 42;
const OTHERS: &str = "import { Session } from \"./session\";\n\nexport class Login {\n  constructor(private session: Session) {}\n\n  redirect(wanted?: string): string {\n    if (this.session.cart) return \"/checkout\";\n    return wanted ?? \"/\";\n  }\n}\n";
/// The button in the tab with the changes of all worktrees.
const CLASSES: (f32, f32) = (362.0, 79.0);
/// How much lower everything stands below the line that tells what has happened.
const LINE: f32 = 41.0;
const TASK: &str = "Fix the login redirect";
const NOTE: &str = "Also refuse //other.example";

const CLAUDE: &[&str] = &[
    "\x1b[2J\x1b[H\x1b[1m> Fix the login redirect\x1b[0m\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mRead\x1b[0m(packages/web/login.ts)\r\n",
    "  \x1b[90m└ 9 lines\x1b[0m\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mUpdate\x1b[0m(packages/web/login.ts)\r\n",
    "  \x1b[90m└ 8 lines added, 1 removed\x1b[0m\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mWrite\x1b[0m(packages/web/same-site.ts)\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mBash\x1b[0m(rm packages/web/any-site.ts)\r\n",
    "\r\n\x1b[32m●\x1b[0m Fixed. All tests pass.\r\n",
];
const CODEX: &[&str] = &[
    "\x1b[2J\x1b[H\x1b[1m› Port the checkout\x1b[0m\r\n",
    "\r\n• \x1b[1mExplored\x1b[0m\r\n",
    "  \x1b[90m└ Read cart.ts, checkout.ts\x1b[0m\r\n",
    "\r\n• \x1b[1mEdited\x1b[0m apps/web/checkout.ts \x1b[32m+2\x1b[0m \x1b[31m-1\x1b[0m\r\n",
    "\r\n• \x1b[1mEdited\x1b[0m packages/web/login.ts \x1b[32m+1\x1b[0m\r\n",
    "\r\n• The payments package is missing here.\r\n",
    "\r\n  Would you like to run the following command?\r\n  \x1b[1m$ npm install @shop/payments\x1b[0m\r\n",
    "\r\n\x1b[36m› 1. Yes, proceed\x1b[0m\r\n  2. No, and tell Codex what to do differently\r\n",
];
const ANSWERED: &[&str] = &[
    "\x1b[2J\x1b[H\x1b[1m› Port the checkout\x1b[0m\r\n\r\n• \x1b[1mRan\x1b[0m npm install @shop/payments\r\n",
    "  \x1b[90m└ added 4 packages\x1b[0m\r\n",
    "\r\n• The checkout uses the new payments now. It is committed.\r\n",
];
const NOTES: &[&str] = &[
    "\x1b[2J\x1b[H\x1b[1m> Sort the notes\x1b[0m\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mList\x1b[0m(notes)\r\n",
    "  \x1b[90m└ 48 files\x1b[0m\r\n",
    "\r\n\x1b[32m●\x1b[0m I will sort them by month.\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mBash\x1b[0m(git mv 2026-11-*.md november/)\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mBash\x1b[0m(git mv 2026-12-*.md december/)\r\n",
    "\r\n\x1b[32m●\x1b[0m \x1b[1mUpdate\x1b[0m(README.md)\r\n",
    "\r\n\x1b[32m●\x1b[0m All 48 notes are in a folder for their month.\r\n",
];

fn ago(minutes: u64) -> u64 {
    kw_gui::store::now() - minutes * 60_000
}

/// What the projects look like when so many agents were started and this has happened.
fn world(agents: usize, activities: [Value; 3], has_conflict: bool, has_failed: bool) -> Value {
    let mut value = busy();
    // Each agent has a terminal of its own, and there are no others.
    let started = ["se_1", "se_3", "se_4"].map(Value::from);
    value["sessions"].as_array_mut().unwrap().retain(|session| started[..agents].contains(&session["id"]));
    let all = value["agents"].as_array_mut().unwrap();
    all.truncate(agents);
    // So long ago as the news tells it, in minutes.
    for ((agent, activity), done) in all.iter_mut().zip(activities).zip([4, 1, 20]) {
        let minutes = if activity.get("done").is_some() {
            done
        } else if activity == "working" {
            2
        } else {
            12
        };
        agent["status"]["since"] = json!(ago(minutes));
        agent["status"]["activity"] = activity;
        agent["crew"] = json!([]);
    }
    if has_conflict {
        value["conflicts"] = json!([{
            "project": "pr_1", "base": BASE, "looked_at": ["ws_2", "ws_3"], "blind": [],
            "clashes": [{"one": "ws_2", "other": "ws_3", "conflict": {"files": [FILE], "count": 1}, "since": 0}],
        }]);
    }
    if has_failed {
        let card = |workspace: &str, ending: Value, swap: Value| {
            json!({"workspace": workspace, "standing": "fresh", "stage": null, "evidence": {
                "workspace": workspace, "session": "se_1", "command": "npm test", "mark": {"head": "h", "tree": "t"},
                "was_disturbed": false, "ending": ending, "began": 0, "took": 4000, "swap": swap,
            }})
        };
        value["checks"] = json!([card("ws_2", json!({"failed": 1}), Value::Null)]);
    }
    value
}

fn working() -> Value {
    json!("working")
}

/// What the user comes back to: one agent waits, and what the others have done has a failed check and a conflict.
fn eventful() -> Value {
    let done = || json!({"done": "completed"});
    let mut value = world(3, [done(), json!({"needs_you": "permission"}), done()], true, true);
    value["news"] = news(&[]);
    value
}

/// What has happened meanwhile, without that of the worktrees that were opened since.
fn news(opened: &[&str]) -> Value {
    let event = |workspace: &str, subject: Value, what: Value, minutes| json!({"workspace": workspace, "subject": subject, "what": what, "at": ago(minutes)});
    let mut events = vec![
        event("ws_3", json!({"agent": "ag_2"}), json!({"permission": "codex"}), 12),
        event("ws_2", json!("check"), json!("check_failed"), 3),
        event("ws_2", json!({"conflict": "ws_3"}), json!("conflict"), 13),
        event("ws_2", json!({"agent": "ag_1"}), json!({"done": "claude"}), 4),
        event("ws_4", json!({"agent": "ag_3"}), json!({"done": "claude"}), 20),
    ];
    events.retain(|event| !opened.iter().any(|opened| event["workspace"] == *opened));
    json!({"events": events})
}

fn with_news(mut value: Value, opened: &[&str]) -> Value {
    value["news"] = news(opened);
    value
}

/// Only a worktree at rest whose check has passed is ready, so that the first place in the order is true.
fn ready() -> Value {
    let done = || json!({"done": "completed"});
    let mut value = world(3, [done(), done(), done()], true, true);
    let mut passed = value["checks"][0].clone();
    passed["workspace"] = json!("ws_3");
    passed["evidence"]["workspace"] = json!("ws_3");
    passed["evidence"]["ending"] = json!("passed");
    value["checks"].as_array_mut().unwrap().push(passed);
    value
}

fn class(name: &str, kind: ClassKind, change: Change, members: &[(&str, &str, Change)]) -> ClassChange {
    let place = Place { path: FILE.into(), first: 4, last: 4 };
    let member = |(name, of, change): &(&str, &str, Change)| {
        let member = Member {
            name: (*name).into(),
            kind: MemberKind::Method,
            of: Some((*of).into()),
            parameters: Some(Vec::new()),
            from: None,
            visibility: Visibility::Public,
            is_static: false,
            is_abstract: false,
            places: vec![place.clone()],
            text: 1,
        };
        MemberChange { member, change: *change, before: None }
    };
    let class = Class {
        id: format!("web/{name}"),
        name: name.into(),
        space: "packages/web".into(),
        kind,
        places: vec![place.clone()],
        members: vec![],
        outside: vec![],
        outline: 1,
    };
    ClassChange {
        class,
        change,
        origin: None,
        moved_from: None,
        members: members.iter().map(member).collect(),
        has_other_outline: false,
    }
}

fn report() -> ClassReport {
    use Change::{Added, Changed, Removed, Same};
    let relation = |from: &str, kind, to: &str, amount, change| {
        let id = |name: &str| format!("web/{name}");
        RelationChange { relation: Relation { from: id(from), to: id(to), kind, amount, members: vec![] }, change }
    };
    let classes = vec![
        class("LoginPage", ClassKind::Class, Same, &[]),
        class("Login", ClassKind::Class, Changed, &[("redirect", "string", Changed), ("leave", "void", Added)]),
        class("Session", ClassKind::Class, Same, &[]),
        class("Rule", ClassKind::Interface, Same, &[]),
        class("SameSite", ClassKind::Class, Added, &[("allows", "boolean", Added)]),
        class("AnySite", ClassKind::Class, Removed, &[("allows", "boolean", Removed)]),
    ];
    let relations = vec![
        relation("LoginPage", RelationKind::Holds, "Login", Some(Amount::One), Same),
        relation("Login", RelationKind::Holds, "Session", Some(Amount::One), Same),
        relation("Login", RelationKind::Holds, "SameSite", Some(Amount::One), Added),
        relation("SameSite", RelationKind::Implements, "Rule", None, Added),
        relation("AnySite", RelationKind::Implements, "Rule", None, Removed),
    ];
    ClassReport { changes: ClassChanges { classes, relations, ..ClassChanges::default() }, ..ClassReport::default() }
}

/// Of the worktree "checkout", which has changed the same method in its own way.
fn others_report() -> ClassReport {
    let mut login = class("Login", ClassKind::Class, Change::Changed, &[("redirect", "string", Change::Changed)]);
    login.members[0].member.text = 2;
    ClassReport { changes: ClassChanges { classes: vec![login], ..ClassChanges::default() }, ..ClassReport::default() }
}

fn order() -> MergeOrder {
    serde_json::from_value(json!({
        "base": BASE, "blind": [],
        "steps": [
            {"workspace": "ws_3", "missing": [], "files": 2, "conflict": null, "with": []},
            {"workspace": "ws_2", "missing": ["commit", "check"], "files": 3, "conflict": {"files": [FILE], "count": 1},
             "with": [{"workspace": "ws_3", "conflict": {"files": [FILE], "count": 1}}]},
        ],
    }))
    .unwrap()
}

fn answer(request: &Request) -> Option<Result<Reply, Failure>> {
    let file = |path: &str, kind: &str, added: u32, removed: u32| {
        json!({"path": path, "area": "changes", "kind": kind, "on_disk": 7, "stamp": 1,
               "lines": {"added": added, "removed": removed}})
    };
    let text = |text: &str| Content::Text(text.to_owned());
    Some(Ok(match request {
        Request::InstalledAgents => Reply::Installed(vec![AgentKind::Claude, AgentKind::Codex, AgentKind::Gemini]),
        Request::StartAgent(new) => {
            let there = new.workspace.as_ref().map(|workspace| json!(workspace.as_str()));
            let sessions = world(3, [working(), working(), working()], false, false)["sessions"].take();
            let own = sessions.as_array().unwrap().iter().find(|session| Some(&session["workspace"]) == there.as_ref());
            Reply::Session(serde_json::from_value(own.unwrap().clone()).unwrap())
        }
        Request::DefaultBranch { .. } => Reply::DefaultBranch(BASE.to_owned()),
        Request::FindConflicts { .. } => {
            let found = world(3, [working(), working(), working()], true, false)["conflicts"][0].take();
            Reply::Conflicts(serde_json::from_value(found).unwrap())
        }
        Request::OrderMerges { .. } => Reply::MergeOrder(order()),
        Request::ShowTurns { workspace } => {
            let turn = |number: u32, moment: &str, files: u32, minutes: u64| {
                json!({"number": number, "at": ago(minutes), "moment": moment,
                       "agent": "claude", "files": files, "saved": {"head": "h", "tree": "t"}})
            };
            let turns =
                [turn(1, "before", 1, 38), turn(2, "after", 2, 31), turn(3, "before", 1, 12), turn(4, "after", 3, 4)];
            Reply::Turns(
                serde_json::from_value(json!({"workspace": workspace, "next": 5, "checkpoints": turns})).unwrap(),
            )
        }
        Request::PreviewRewind { .. } => {
            let name = |path: &str| kw_core::path::FileName(path.into());
            let gone = vec![name("packages/web/same-site.ts")];
            let files = [&gone[..], &[name("packages/web/any-site.ts"), name(FILE)]];
            Reply::Rewound { undo: None, files: files.concat(), gone: Some(gone), staying: vec![] }
        }
        Request::Look { look, workspace } => match look {
            Look::Changes => {
                let files = json!([
                    file(FILE, "modified", 8, 1),
                    file("packages/web/same-site.ts", "untracked", 5, 0),
                    file("packages/web/any-site.ts", "deleted", 0, 5),
                ]);
                let (branch, head) = (Some("fix-login".to_owned()), Some("a".repeat(40)));
                let files = serde_json::from_value(files).unwrap();
                Reply::WorkingTree(Box::new(WorkingTree { head, branch, files, ..WorkingTree::default() }))
            }
            Look::Since { .. } => {
                let files = match workspace.as_str() {
                    "ws_2" => json!([
                        file(FILE, "modified", 8, 1),
                        file("packages/web/same-site.ts", "added", 5, 0),
                        file("packages/web/any-site.ts", "deleted", 0, 5),
                    ]),
                    "ws_3" => json!([file(FILE, "modified", 1, 0), file("apps/web/checkout.ts", "modified", 2, 1)]),
                    _ => json!([]),
                };
                let files = serde_json::from_value(files).unwrap();
                Reply::ChangeSet(Box::new(ChangeSet::new(Comparison::Since("a".repeat(40)), files)))
            }
            Look::Versions { path, .. } if path.ends_with("same-site.ts") => Reply::Versions(Box::new(Versions {
                before: Content::Missing,
                after: text(
                    "export class SameSite implements Rule {\n  allows(url: string): boolean {\n    return url.startsWith(\"/\");\n  }\n}\n",
                ),
            })),
            Look::Versions { path, .. } if path.ends_with("any-site.ts") => Reply::Versions(Box::new(Versions {
                before: text(
                    "export class AnySite implements Rule {\n  allows(): boolean {\n    return true;\n  }\n}\n",
                ),
                after: Content::Missing,
            })),
            Look::Versions { .. } => {
                let after = if workspace.as_str() == "ws_3" { OTHERS } else { AFTER };
                Reply::Versions(Box::new(Versions { before: text(BEFORE), after: text(after) }))
            }
            Look::Classes { .. } if workspace.as_str() == "ws_3" => {
                Reply::Classes(ClassAnswer::Report(Box::new(others_report())))
            }
            Look::Classes { .. } => Reply::Classes(ClassAnswer::Report(Box::new(report()))),
            _ => return None,
        },
        _ => return None,
    }))
}

struct Film {
    desk: Desk,
    folder: PathBuf,
}

impl Film {
    fn open(value: Value, folder: PathBuf, is_dark: bool) -> Self {
        Self::open_again(selected("ws_2"), value, folder, is_dark)
    }

    /// As it was left.
    fn open_again(ui: Ui, value: Value, folder: PathBuf, is_dark: bool) -> Self {
        let has_terminal = value["sessions"].as_array().is_some_and(|all| !all.is_empty());
        let mut desk = desk_with(ui, value, answer);
        if has_terminal {
            desk.opened("se_1");
        }
        let palette = if is_dark { Palette::dark() } else { Palette::light() };
        desk.cx.update_window(desk.window.into(), |_, window, cx| theme::paint(palette, window, cx)).unwrap();
        desk.settle();
        Self { desk, folder }
    }

    /// Waits until the window looks the same twice: what it draws can ask for more, and colors come from another thread.
    fn take(&mut self, name: &str) {
        let window = self.desk.window.into();
        let mut picture = self.desk.cx.capture_screenshot(window).unwrap();
        loop {
            self.desk.settle();
            let next = self.desk.cx.capture_screenshot(window).unwrap();
            if next == picture {
                break;
            }
            picture = next;
        }
        picture.save(self.folder.join(format!("{name}.png"))).unwrap();
        println!("{name}");
    }

    /// The user comes to the window after a long time.
    fn comes_back(&mut self) {
        self.desk.store.update(&mut self.desk.cx, |store, cx| store.note(Sign::Front, kw_gui::store::now(), cx));
        self.desk.settle();
    }

    /// The tab with the classes of all worktrees. Each answer leads to the next question.
    fn shows_all_worktrees(&mut self, lower: f32) {
        self.desk.does(ShowAllWorktrees);
        (0..4).for_each(|_| self.desk.settle());
        self.desk.click(gpui::MouseButton::Left, CLASSES.0, CLASSES.1 + lower);
        (0..4).for_each(|_| self.desk.settle());
    }

    fn print(&mut self, session: &str, text: &str) {
        self.desk.daemon.print(session, Output::Bytes(text.as_bytes().to_vec()));
        self.desk.settle();
    }

    /// Every part of what an agent writes, one picture after each.
    fn runs(&mut self, session: &str, lines: &[&str], name: &str) {
        self.desk.opened(session);
        for (at, line) in lines.iter().enumerate() {
            self.print(session, line);
            self.take(&format!("{name}-{at}"));
        }
    }

    /// One picture for every few letters.
    fn types(&mut self, text: &str, name: &str) {
        let letters: Vec<char> = text.chars().collect();
        for (at, part) in letters.chunks(3).enumerate() {
            self.desk.write(&part.iter().collect::<String>());
            self.take(&format!("{name}-{at}"));
        }
    }
}

/// The user gives out the work.
fn leaves(folder: PathBuf) {
    let all = || [working(), working(), working()];
    // They have only just begun.
    let begun = |agents| {
        let mut value = world(agents, all(), false, false);
        for agent in value["agents"].as_array_mut().unwrap() {
            agent["status"]["since"] = json!(kw_gui::store::now());
        }
        value
    };
    let mut film = Film::open(begun(0), folder, true);
    film.take("start");
    let given = [("se_1", TASK, CLAUDE), ("se_3", "Port the checkout", CODEX), ("se_4", "Sort the notes", NOTES)];
    for (number, (session, task, lines)) in (1..).zip(given) {
        film.desk.does(SelectWorkspace(number));
        film.desk.press("cmd-alt-t", "ctrl-alt-t");
        film.desk.is_asked();
        film.desk.settle();
        if session == "se_3" {
            film.desk.press("tab", "tab");
        }
        film.take(&format!("ask{number}"));
        film.types(task, &format!("ask{number}"));
        film.desk.press("enter", "enter");
        film.desk.learns(begun(number));
        film.desk.opened(session);
        film.print(session, lines[0]);
        film.take(&format!("given-{number}"));
    }
    film.desk.does(SelectWorkspace(1));
    // A terminal that is shown again gets its text anew.
    film.desk.is_live("se_1");
    film.print("se_1", CLAUDE[0]);
    film.take("given");
}

/// What goes on without a window. Each terminal is looked at for its picture.
fn works(folder: PathBuf) {
    let all = || [working(), working(), working()];
    let mut film = Film::open(world(3, all(), false, false), folder, true);
    film.runs("se_1", CLAUDE, "claude");
    film.desk.learns(world(3, all(), true, false));
    film.desk.settle();
    film.take("clash");
    film.desk.does(SelectWorkspace(2));
    film.runs("se_3", CODEX, "codex");
    film.desk.does(SelectWorkspace(3));
    film.runs("se_4", NOTES, "notes");
}

/// The window as the user has left it.
fn left() -> Ui {
    Ui { last_input: Some(ago(AWAY)), ..selected("ws_2") }
}

/// The user is back.
fn returns(folder: PathBuf) {
    let done = || json!({"done": "completed"});
    let mut film = Film::open_again(left(), eventful(), folder, true);
    film.print("se_1", &CLAUDE.concat());
    film.take("failed");
    film.comes_back();
    film.take("back");
    film.desk.does(ShowNews);
    film.desk.settle();
    film.take("told");
    film.desk.press("escape", "escape");
    film.desk.does(ShowTurns);
    film.desk.settle();
    film.take("rewind");
    film.desk.press("escape", "escape");
    film.desk.does(SelectWorkspace(2));
    film.desk.opened("se_3");
    film.print("se_3", &CODEX.concat());
    film.take("asks");
    film.desk.learns(with_news(world(3, [done(), working(), done()], true, true), &["ws_3"]));
    film.runs("se_3", ANSWERED, "answered");

    film.desk.does(SelectWorkspace(1));
    film.shows_all_worktrees(LINE);
    film.take("shape");
    film.desk.does(ReviewChanges);
    // Choosing Classes in All changes left the shared setting on classes; show the lines for the next part.
    let classes = |film: &Film| film.desk.shell().read_with(&film.desk.cx, |shell, cx| shell.shows_classes(cx));
    if classes(&film) {
        film.desk.press("alt-c", "alt-c");
    }
    assert!(!classes(&film), "the film must show the lines of the review");
    // Colors of the code come from another thread.
    film.desk.pass(1000);
    film.desk.settle();
    film.take("lines");
    for _ in 0..3 {
        film.desk.press("f7", "f7");
    }
    film.desk.press("cmd-shift-a", "ctrl-alt-a");
    film.take("note");
    film.types(NOTE, "note");
    // Enter sends at once now; "Collect" leaves the note in the picture that follows.
    film.desk.press("tab", "tab");
    film.desk.press("tab", "tab");
    film.desk.press("enter", "enter");
    film.desk.settle();
    film.take("noted");
    film.desk.learns(with_news(ready(), &["ws_2", "ws_3"]));
    film.desk.press("cmd-shift-m", "ctrl-shift-m");
    film.desk.settle();
    film.take("order");
}

/// Pictures for the README and the site that no test draws, in one of both colors.
fn stills(folder: PathBuf, is_dark: bool) {
    let end = if is_dark { "-dark" } else { "" };
    let waits = || {
        let states = [working(), json!({"needs_you": "permission"}), json!({"done": "completed"})];
        world(3, states, true, false)
    };
    let mut film = Film::open(waits(), folder, is_dark);
    film.print("se_1", &CLAUDE[..5].concat());
    film.take(&format!("waiting{end}"));
    film.desk.learns(ready());
    film.desk.press("cmd-shift-m", "ctrl-shift-m");
    film.desk.settle();
    film.take(&format!("merges{end}"));
    film.desk.learns(waits());
    film.desk.settle();
    film.desk.click(gpui::MouseButton::Left, 416.0, 318.0);
    // The ground of an added line, and that below all lines.
    let (window, line, below) = (film.desk.window.into(), (1400, 462), (1400, 1240));
    wait_for(&mut film.desk.cx, "both sides", |cx| {
        let picture = cx.capture_screenshot(window).unwrap();
        picture.get_pixel(line.0, line.1) != picture.get_pixel(below.0, below.1)
    });
    film.desk.pass(1000);
    film.take(&format!("conflict{end}"));

    let mut film = Film::open_again(left(), eventful(), film.folder, is_dark);
    film.print("se_1", &CLAUDE.concat());
    film.comes_back();
    film.desk.does(ShowNews);
    film.desk.settle();
    film.take(&format!("news{end}"));
    film.desk.press("escape", "escape");
    film.desk.learns(ready());
    film.desk.does(ShowAllWorktrees);
    (0..4).for_each(|_| film.desk.settle());
    film.take(&format!("worktree-files{end}"));
    film.shows_all_worktrees(0.0);
    film.take(&format!("worktrees{end}"));
}

fn main() {
    let folder = PathBuf::from(std::env::args_os().nth(1).unwrap());
    std::fs::create_dir_all(&folder).unwrap();
    // Each has a window of its own.
    let scenes: [fn(PathBuf); 5] = [leaves, works, returns, |to| stills(to, true), |to| stills(to, false)];
    let running = scenes.map(|scene| {
        let folder = folder.clone();
        std::thread::spawn(move || scene(folder))
    });
    for scene in running {
        scene.join().unwrap();
    }
}
