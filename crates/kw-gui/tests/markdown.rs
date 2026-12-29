//! Files with Markdown as readers see them, in a window whose files are really on the disk.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::{Context, Entity, MouseButton, Window};
use kw_app::api::{Failure, FailureKind, FileAnswer, FileAsk, FileState, Reply, Request, Seen};
use kw_core::id::SessionId;
use kw_core::layout::{Content, Edge, Layout};
use kw_core::text::{Document, Form};
use kw_core::ui::Ui;
use kw_gui::drawings::Painter;
use kw_gui::editor::{FileView, Goal, Reading};
use kw_gui::shell::Shell;
use kw_gui::theme::{Palette, paint as paint_window};
use kw_gui::web::Web;
use rstest::rstest;
use support::desk::{Desk, busy, desk_with, desk_with_watching, selected};
use support::{shot, wait_for};
use tempfile::TempDir;

const README: &str = "---\ntitle: Shop\nstatus: draft\n---\n# Shop\n\nA **small** shop with `cargo`, see [the guide](docs/guide.md#install).\n\n\
    ![Logo](docs/red.png)\n\n## Work\n\n- [x] Sign in\n- [ ] Checkout\n\n1. Open\n2. Close\n   - not on Sundays\n\n> [!NOTE]\n> Prices are in cents.\n\n\
    | Route | Method | Since |\n| --- | :---: | ---: |\n| `/login` | POST | 1.0 |\n| `/cart` | GET | 1.2 |\n\n\
    ```rust\nfn main() {\n    // Starts the shop.\n    println!(\"open\");\n}\n```\n\n~~Old~~ text with a footnote[^1].\n\n[^1]: At the end.\n";

struct Shop {
    desk: Desk,
    dir: TempDir,
}

fn number(text: &str) -> u64 {
    text.bytes().fold(7, |sum: u64, byte| sum.wrapping_mul(31).wrapping_add(u64::from(byte)))
}

fn file(root: &Path, seen: &Seen) -> FileState {
    let Ok(text) = std::fs::read_to_string(root.join(&seen.path)) else { return FileState::Missing };
    let mark = number(&text);
    if seen.mark == Some(mark) {
        return FileState::Same;
    }
    let document = Document { text, form: Form::default(), stamp: mark, is_lossy: false };
    FileState::Text { mark, document: Box::new(document) }
}

fn answer(root: &Path, ask: &FileAsk) -> Option<FileAnswer> {
    match ask {
        FileAsk::Look { files, .. } => {
            Some(FileAnswer::Look { folders: Vec::new(), files: files.iter().map(|seen| file(root, seen)).collect() })
        }
        FileAsk::Save { path, text, .. } => {
            std::fs::write(root.join(path), text).unwrap();
            Some(FileAnswer::Saved { stamp: number(text), mark: number(text) })
        }
        FileAsk::Move { from, to } => {
            std::fs::rename(root.join(from), root.join(to)).unwrap();
            Some(FileAnswer::Done)
        }
        _ => None,
    }
}

impl Shop {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::start(files, false)
    }

    fn new_watching(files: &[(&str, &str)]) -> Self {
        Self::start(files, true)
    }

    fn start(files: &[(&str, &str)], watching: bool) -> Self {
        let dir = TempDir::new().unwrap();
        // The state has whole paths without links, and temporary folders are behind one on macOS.
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("docs")).unwrap();
        for (path, text) in files {
            std::fs::write(root.join(path), text).unwrap();
        }
        let state = busy().to_string().replace("/code/shop-fix-login", root.to_str().unwrap());
        let ui = Ui { side: None, ..selected("ws_2") };
        let answer = move |request: &Request| match request {
            Request::Files { ask, .. } => answer(&root, ask).map(|answer| Ok(Reply::Files(answer))),
            _ => None,
        };
        let mut desk = if watching {
            desk_with_watching(ui, serde_json::from_str(&state).unwrap(), answer)
        } else {
            desk_with(ui, serde_json::from_str(&state).unwrap(), answer)
        };
        desk.cx.update(|cx| cx.set_global(Painter(env!("CARGO_BIN_EXE_killerwhale").into())));
        desk.opened("se_1");
        Self { desk, dir }
    }

    fn open(&mut self, path: &str, goal: Option<Goal>) -> Entity<FileView> {
        let (shell, window) = (self.desk.shell(), self.desk.window.into());
        let open = self.desk.cx.update_window(window, |_, window, cx| {
            shell.update(cx, |shell, cx| shell.open_file(path.into(), true, goal, window, cx));
        });
        open.unwrap();
        self.wait_until_shown(path)
    }

    fn wait_until_shown(&mut self, path: &str) -> Entity<FileView> {
        let (shell, window) = (self.desk.shell(), self.desk.window.into());
        let mut shown = None;
        wait_for(&mut self.desk.cx, path, |cx| {
            let view =
                cx.update_window(window, |_, window, cx| shell.update(cx, |shell, cx| shell.file_shown(window, cx)));
            let is_wanted = |view: &Entity<FileView>, cx: &gpui::App| {
                let view = view.read(cx);
                view.path == Path::new(path) && !view.is_loading()
            };
            shown = view.unwrap().filter(|view| cx.update(|cx| is_wanted(view, cx)));
            shown.is_some()
        });
        let view = shown.unwrap();
        self.wait_until_read(&view);
        view
    }

    /// Another thread reads a text before it is drawn.
    fn wait_until_read(&mut self, view: &Entity<FileView>) {
        wait_for(&mut self.desk.cx, "the preview", |cx| {
            view.read_with(cx, |view, cx| {
                view.reading(cx) == Reading::Source || view.preview().is_some() || view.obstacle().is_some()
            })
        });
        self.desk.settle();
    }

    fn read_as(&mut self, view: &Entity<FileView>, reading: Reading) {
        let window = self.desk.window.into();
        let change = |window: &mut gpui::Window, cx: &mut gpui::App| {
            view.update(cx, |view, cx| view.read_as(reading, window, cx));
        };
        self.desk.cx.update_window(window, |_, window, cx| change(window, cx)).unwrap();
        self.wait_until_read(view);
    }

    fn reading(&self, view: &Entity<FileView>) -> Reading {
        view.read_with(&self.desk.cx, |view, cx| view.reading(cx))
    }

    /// What readers see, as text.
    fn seen(&self, view: &Entity<FileView>) -> String {
        view.read_with(&self.desk.cx, |view, cx| view.preview().map(|preview| preview.text(cx)).unwrap_or_default())
    }

    /// The first block that can be seen.
    fn top(&self, view: &Entity<FileView>) -> usize {
        view.read_with(&self.desk.cx, |view, cx| view.preview().unwrap().scroll_top(cx).item_ix)
    }

    /// A place is found when the text has been laid out once, so that takes some frames.
    fn wait_until_on_top(&mut self, view: &Entity<FileView>, block: usize, name: &str) {
        let window = self.desk.window.into();
        wait_for(&mut self.desk.cx, "the place", |cx| {
            // Without a screen nobody asks for the next frame.
            cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
            shot(cx, window, name);
            view.read_with(cx, |view, cx| view.preview().is_some_and(|preview| preview.scroll_top(cx).item_ix == block))
        });
    }

    fn line(&self, view: &Entity<FileView>) -> u32 {
        view.read_with(&self.desk.cx, |view, cx| view.editor().unwrap().read(cx).cursor_position().line + 1)
    }

    fn others_write(&mut self, path: &str, text: &str) {
        std::fs::write(self.dir.path().join(path), text).unwrap();
        let shell = self.desk.shell();
        self.desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
        self.desk.settle();
    }

    fn wait_until_seen(&mut self, view: &Entity<FileView>, text: &str) {
        // The preview is drawn anew in the first pause.
        self.desk.pass(200);
        wait_for(&mut self.desk.cx, text, |cx| {
            view.read_with(cx, |view, cx| view.preview().is_some_and(|preview| preview.text(cx).contains(text)))
        });
        self.desk.settle();
    }

    fn trouble(&mut self) -> String {
        let shell = self.desk.shell();
        wait_for(&mut self.desk.cx, "a message", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));
        shell.read_with(&self.desk.cx, |shell, _| shell.trouble().unwrap().to_string())
    }
}

/// So many blocks that only some of them fit into the window.
fn long(first: &str) -> String {
    let parts: Vec<_> = (0..60).map(|part| format!("## Part {part}\n\nText of part {part}.\n")).collect();
    format!("{first}\n\n{}", parts.join("\n"))
}

/// Of the first line below the bar.
/// The button above a text with pictures in the web.
const LOAD: (f32, f32) = (523.0, 109.0);
const FIRST_LINE: (f32, f32) = (330.0, 118.0);

#[test]
fn given_readme_when_opening_it_then_it_is_shown_as_readers_see_it() {
    // Given
    let mut shop = Shop::new(&[("README.md", README)]);
    let red = image::RgbImage::from_pixel(60, 40, image::Rgb([250, 0, 0]));
    red.save(shop.dir.path().join("docs/red.png")).unwrap();

    // When
    let view = shop.open("README.md", None);
    let is_red = |picture: &image::RgbaImage| picture.pixels().filter(|pixel| pixel.0[..3] == [250, 0, 0]).count();
    let mut reds = 0;
    let window = shop.desk.window.into();
    wait_for(&mut shop.desk.cx, "the picture", |cx| {
        reds = is_red(&shot(cx, window, "markdown"));
        reds > 0
    });

    // Then
    let seen = shop.seen(&view);
    assert!(seen.contains("A small shop with cargo, see the guide."), "{seen}");
    assert!(!seen.contains("## Work") && !seen.contains("[x]"), "{seen}");
}

#[rstest]
#[case::markdown("README.md", "# Shop\n", true, Reading::Preview)]
#[case::user_wants_the_source("README.md", "# Shop\n", false, Reading::Source)]
#[case::nothing_to_read("README.md", "", true, Reading::Source)]
#[case::other_file("main.rs", "# Shop\n", true, Reading::Source)]
fn given_file_when_opening_it_then_it_is_shown_in_the_fitting_way(
    #[case] path: &str,
    #[case] text: &str,
    #[case] previews: bool,
    #[case] expected: Reading,
) {
    // Given
    let mut shop = Shop::new(&[(path, text)]);
    shop.desk.chooses(|settings| settings.edit.previews = previews);

    // When
    let view = shop.open(path, None);

    // Then
    assert_eq!(shop.reading(&view), expected);
}

#[test]
fn given_place_in_the_source_when_opening_the_file_there_then_the_source_is_shown() {
    // Given
    let mut shop = Shop::new(&[("README.md", README)]);

    // When
    let view = shop.open("README.md", Some(Goal { line: 5, part: None }));

    // Then
    assert_eq!((shop.reading(&view), shop.line(&view)), (Reading::Source, 5));
}

#[test]
fn given_preview_when_going_to_the_source_with_the_keyboard_then_it_can_be_edited_and_saved_from_the_preview() {
    // Given
    let mut shop = Shop::new(&[("README.md", "# Shop\n")]);
    let view = shop.open("README.md", None);
    shop.desk.write("lost");

    // When
    shop.desk.press("cmd-shift-v", "ctrl-shift-v");
    shop.desk.write("New ");
    shop.desk.press("cmd-shift-v", "ctrl-shift-v");
    shop.desk.press("cmd-s", "ctrl-s");
    wait_for(&mut shop.desk.cx, "the save", |cx| view.read_with(cx, |view, _| !view.is_busy()));

    // Then
    assert_eq!(shop.reading(&view), Reading::Preview);
    assert_eq!(std::fs::read_to_string(shop.dir.path().join("README.md")).unwrap(), "New # Shop\n");
    shop.wait_until_seen(&view, "New # Shop");
}

#[test]
fn given_source_and_preview_side_by_side_when_typing_then_the_preview_follows() {
    // Given
    let mut shop = Shop::new(&[("README.md", &long("# Shop"))]);
    let view = shop.open("README.md", Some(Goal { line: 200, part: None }));
    shop.read_as(&view, Reading::Both);

    // When
    shop.desk.write("Typed at the end");
    shop.wait_until_seen(&view, "Typed at the end");
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-both");

    // Then
    assert!(shop.top(&view) > 60, "{}", shop.top(&view));
}

#[test]
fn given_reader_in_the_middle_when_an_agent_writes_more_then_the_reader_stays_there() {
    // Given
    let mut shop = Shop::new(&[("README.md", &long("# Shop"))]);
    let view = shop.open("README.md", None);
    shop.desk.press("pagedown", "pagedown");
    shop.desk.press("space", "space");
    let before = shop.top(&view);

    // When
    shop.others_write("README.md", &long("# Shop").replace("Text of part 50.", "Text of part 50.\n\nMore."));
    shop.wait_until_seen(&view, "More.");

    // Then
    assert!(before > 5, "{before}");
    assert_eq!(shop.top(&view), before);
}

#[test]
fn given_link_to_a_heading_when_clicking_it_then_the_heading_is_on_top() {
    // Given
    let mut shop = Shop::new(&[("README.md", &long("[To a part](#part-30)"))]);
    let view = shop.open("README.md", None);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);

    // Then: a heading and a text for each part, after the link.
    shop.wait_until_on_top(&view, 61, "markdown-heading");
}

#[rstest]
#[case::heading("[To the guide](docs/guide.md#install)", Reading::Preview, 1)]
#[case::line("[To the guide](docs/guide.md#L3)", Reading::Source, 3)]
#[case::escaped("[To the guide](./docs/../docs/guide%2Emd)", Reading::Preview, 1)]
fn given_link_to_a_file_when_clicking_it_then_the_file_opens_there(
    #[case] link: &str,
    #[case] reading: Reading,
    #[case] line: u32,
) {
    // Given
    let mut shop = Shop::new(&[("README.md", link), ("docs/guide.md", "# Guide\n\n## Install\n")]);
    shop.open("README.md", None);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);
    let view = shop.wait_until_shown("docs/guide.md");

    // Then
    assert_eq!((shop.reading(&view), shop.line(&view)), (reading, line));
}

#[test]
fn given_link_to_a_heading_of_another_file_when_clicking_it_then_it_is_on_top_there() {
    // Given
    let guide = long("# Guide");
    let mut shop = Shop::new(&[("README.md", "[To the guide](docs/guide.md#part-30)"), ("docs/guide.md", &guide)]);
    shop.open("README.md", None);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);
    let view = shop.wait_until_shown("docs/guide.md");

    // Then: a heading and a text for each part, after the title.
    shop.wait_until_on_top(&view, 61, "markdown-other");
}

#[rstest]
#[case::missing("[To the guide](guide.md)", "There is no such file: ", "/guide.md")]
#[case::folder("[To the guide](docs)", "This is a folder: ", "/docs")]
#[case::no_heading("[To the guide](#usage)", "There is no heading \u{201c}usage\u{201d} in this file", "")]
#[case::outside("[To the guide](/usr/bin/env)", "This file is outside of the workspace: ", "/env")]
#[case::hidden_host("[To the guide](https://example.com@ex\u{430}mple.org/)", "This address was not opened", "")]
fn given_link_that_leads_nowhere_when_clicking_it_then_the_user_hears_why(
    #[case] link: &str,
    #[case] begin: &str,
    #[case] end: &str,
) {
    // Given
    let mut shop = Shop::new(&[("README.md", link)]);
    shop.open("README.md", None);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);
    let trouble = shop.trouble();

    // Then
    assert!(trouble.starts_with(begin) && trouble.ends_with(end), "{trouble}");
}

#[test]
fn given_open_preview_when_the_file_gets_another_extension_then_it_is_text() {
    // Given
    let mut shop = Shop::new(&[("README.md", "# Shop\n")]);
    let view = shop.open("README.md", None);

    // When
    shop.desk.cx.update(|cx| view.update(cx, |view, cx| view.let_go(Some(PathBuf::from("README.txt")), cx)));
    shop.desk.settle();

    // Then
    assert_eq!(shop.reading(&view), Reading::Source);
}

/// Whoever draws one goes down with every level: the window would end, and again with every start that opens the file.
#[rstest]
#[case::quotes(format!("{}a", "> ".repeat(3_000)), "Its parts lie too deep in each other")]
#[case::html(format!("{}a", "<div>".repeat(5_000)), "Its parts lie too deep in each other")]
#[case::fence_in_a_formula(format!("$$\n~~~\n$$\n{}a", ">".repeat(200)), "Its parts lie too deep in each other")]
#[case::code_in_a_formula(format!("$`$ {}a{} `", "*a ".repeat(3_000), "*".repeat(3_000)), "Its parts lie too deep in each other")]
#[case::formula_that_is_none(format!("$ {}a{} $", "*a ".repeat(3_000), "*".repeat(3_000)), "Its parts lie too deep in each other")]
#[case::front_matter(format!("---\n{}a{}\n---\n", "*a ".repeat(3_000), "*".repeat(3_000)), "Its parts lie too deep in each other")]
#[case::one_paragraph("word ".repeat(100_000), "One of its parts is too long, or has too much in it")]
fn given_file_that_would_end_or_stop_the_window_when_opening_it_then_it_says_why_there_is_no_preview(
    #[case] text: String,
    #[case] expected: &str,
) {
    // Given
    let mut shop = Shop::new(&[("README.md", &text)]);

    // When
    let view = shop.open("README.md", None);

    // Then
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-obstacle");
    let obstacle = view.read_with(&shop.desk.cx, |view, _| view.obstacle().cloned());
    assert_eq!(obstacle.as_deref(), Some(expected));
}

#[test]
fn given_file_without_a_preview_when_it_is_repaired_then_the_preview_is_back() {
    // Given
    let mut shop = Shop::new(&[("README.md", &format!("{}a", "> ".repeat(3_000)))]);
    let view = shop.open("README.md", None);

    // When
    shop.read_as(&view, Reading::Source);
    let editor = view.read_with(&shop.desk.cx, |view, _| view.editor().unwrap().clone());
    let window = shop.desk.window.into();
    let write = |window: &mut gpui::Window, cx: &mut gpui::App| {
        editor.update(cx, |editor, cx| editor.set_value("Short", window, cx));
    };
    shop.desk.cx.update_window(window, |_, window, cx| write(window, cx)).unwrap();
    shop.read_as(&view, Reading::Preview);

    // Then
    shop.wait_until_seen(&view, "Short");
}

const GREEN: [u8; 3] = [0, 200, 0];

fn paint(path: PathBuf, color: [u8; 3]) {
    image::RgbImage::from_pixel(60, 40, image::Rgb(color)).save(path).unwrap();
}

impl Shop {
    /// Waits for a picture in this color, and counts the pixels in another one.
    fn wait_for_color(&mut self, wanted: [u8; 3], other: [u8; 3]) -> usize {
        let window = self.desk.window.into();
        let count =
            |picture: &image::RgbaImage, color: [u8; 3]| picture.pixels().filter(|pixel| pixel.0[..3] == color).count();
        let mut others = 0;
        wait_for(&mut self.desk.cx, "the color", |cx| {
            let picture = shot(cx, window, "markdown-pictures");
            others = count(&picture, other);
            count(&picture, wanted) > 0
        });
        others
    }

    /// Like `wait_for_color`, but advances the fake clock by less than the poll pause until the color is there.
    fn wait_for_color_by_passing(&mut self, wanted: [u8; 3], other: [u8; 3]) -> usize {
        let window = self.desk.window.into();
        let count =
            |picture: &image::RgbaImage, color: [u8; 3]| picture.pixels().filter(|pixel| pixel.0[..3] == color).count();
        let mut passed = 0;
        loop {
            self.desk.cx.run_until_parked();
            let picture = shot(&mut self.desk.cx, window, "markdown-pictures");
            let others = count(&picture, other);
            if count(&picture, wanted) > 0 {
                return others;
            }
            assert!(passed < 1_900, "waited in vain: the picture");
            self.desk.pass(100);
            passed += 100;
        }
    }
}

/// Pictures are read one after the other, so the first one has been read when the second one is there.
#[rstest]
#[case::whole_path("![a](SECRET)")]
#[case::drawing_that_names_it("![a](docs/a.svg)")]
#[case::drawing_in_the_text(
    "![a](data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='60'%20height='40'%3E%3Cimage%20width='60'%20height='40'%20href='SECRET'/%3E%3C/svg%3E)"
)]
#[case::html("<img src='SECRET'>")]
#[case::diagram("![a](<diagram:flowchart LR; A --- B; style A fill:#fa0000>)")]
fn given_text_that_names_a_picture_that_is_none_of_the_workspace_when_opening_it_then_it_is_not_shown(
    #[case] text: &str,
) {
    // Given
    let outside = TempDir::new().unwrap();
    let secret = outside.path().canonicalize().unwrap().join("secret.png");
    paint(secret.clone(), [250, 0, 0]);
    let text = text.replace("SECRET", secret.to_str().unwrap());
    let drawing = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='60' height='40'><image width='60' height='40' href='{}'/></svg>",
        secret.display()
    );
    let mut shop = Shop::new(&[("README.md", &format!("{text}\n\n![b](b.png)\n")), ("docs/a.svg", &drawing)]);
    paint(shop.dir.path().join("b.png"), GREEN);

    // When
    shop.open("README.md", None);
    let reds = shop.wait_for_color(GREEN, [250, 0, 0]);

    // Then
    assert_eq!(reds, 0);
}

#[test]
fn given_watched_picture_when_an_agent_changes_it_then_it_is_shown_before_the_poll_time() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the picture watch", |_| daemon.is_watching("a.png"));
    shop.desk.settle();
    shop.wait_for_color(GREEN, LIGHT);

    // When
    image::RgbImage::from_pixel(61, 41, image::Rgb([0, 0, 250])).save(shop.dir.path().join("a.png")).unwrap();
    let sent = shop.desk.daemon.change_watch(&["a.png"]);
    let greens = shop.wait_for_color_by_passing([0, 0, 250], GREEN);

    // Then
    assert!(sent);
    assert_eq!(greens, 0);
}

#[test]
fn given_new_picture_when_it_changes_while_the_replacement_watch_opens_then_it_is_shown() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    paint(shop.dir.path().join("b.png"), [250, 0, 0]);
    shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the picture watch", |_| daemon.is_watching("a.png"));
    shop.desk.settle();
    shop.wait_for_color(GREEN, LIGHT);
    let (opened, gate) = std::sync::mpsc::channel();
    *shop.desk.daemon.watch_gate.lock().unwrap() = Some(gate);

    // When
    shop.others_write("README.md", "![a](a.png)\n\n![b](b.png)\n");
    shop.wait_for_color([250, 0, 0], LIGHT);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the blocked watch", |_| {
        daemon.watch_blocked.load(std::sync::atomic::Ordering::SeqCst)
    });
    paint(shop.dir.path().join("b.png"), [0, 0, 250]);
    opened.send(()).unwrap();
    let reds = shop.wait_for_color([0, 0, 250], [250, 0, 0]);

    // Then
    assert_eq!(reds, 0);
}

#[test]
fn given_text_with_a_picture_that_is_missing_when_an_agent_makes_and_changes_it_then_it_is_shown_each_time() {
    // Given
    let mut shop = Shop::new(&[("README.md", "![a](a.png)\n")]);
    shop.open("README.md", None);

    // When
    paint(shop.dir.path().join("a.png"), GREEN);
    shop.desk.pass(2_100);
    let blues = shop.wait_for_color(GREEN, [0, 0, 250]);
    image::RgbImage::from_pixel(61, 41, image::Rgb([0, 0, 250])).save(shop.dir.path().join("a.png")).unwrap();
    shop.desk.pass(2_100);
    let greens = shop.wait_for_color([0, 0, 250], GREEN);

    // Then
    assert_eq!((blues, greens), (0, 0));
}

#[test]
fn given_preview_that_is_switched_off_in_the_settings_when_it_comes_back_then_it_shows_what_was_typed() {
    // Given
    let mut shop = Shop::new(&[("README.md", "# Shop\n")]);
    let view = shop.open("README.md", None);

    // When
    shop.desk.chooses(|settings| settings.edit.previews = false);
    shop.desk.settle();
    let editor = view.read_with(&shop.desk.cx, |view, _| view.editor().unwrap().clone());
    let window = shop.desk.window.into();
    let focus =
        |window: &mut gpui::Window, cx: &mut gpui::App| editor.update(cx, |editor, cx| editor.focus(window, cx));
    shop.desk.cx.update_window(window, |_, window, cx| focus(window, cx)).unwrap();
    shop.desk.write("Typed ");
    shop.desk.pass(200);
    shop.desk.chooses(|settings| settings.edit.previews = true);
    shop.desk.settle();
    shot(&mut shop.desk.cx, window, "markdown-again");

    // Then
    shop.wait_until_seen(&view, "Typed");
}

/// It would draw one frame after the other without an end.
#[test]
fn given_file_with_nothing_but_blank_lines_when_moving_in_its_source_then_the_preview_does_not_wait_forever() {
    // Given
    let mut shop = Shop::new(&[("README.md", "\n\n\n")]);
    let view = shop.open("README.md", None);
    shop.read_as(&view, Reading::Both);

    // When
    shop.desk.press("down", "down");
    let was_on_its_way = view.read_with(&shop.desk.cx, |view, _| view.preview().unwrap().is_on_its_way());

    // Then
    let window = shop.desk.window.into();
    assert!(was_on_its_way);
    wait_for(&mut shop.desk.cx, "the end of the frames", |cx| {
        cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
        shot(cx, window, "markdown-blank");
        view.read_with(cx, |view, _| !view.preview().unwrap().is_on_its_way())
    });
}

/// Only the end of a text that has grown is read again, where front matter is a text like any other.
#[test]
fn given_open_preview_when_what_was_text_becomes_front_matter_then_its_levels_are_looked_at() {
    // Given
    let first = "---\ntitle: a\n\nWords.\n";
    let mut shop = Shop::new(&[("README.md", first)]);
    let view = shop.open("README.md", None);
    shop.wait_until_seen(&view, "Words.");

    // When
    shop.others_write("README.md", &format!("{first}{}a{}\n---\n", "*a ".repeat(3_000), "*".repeat(3_000)));

    // Then
    wait_for(&mut shop.desk.cx, "the reason", |cx| {
        view.read_with(cx, |view, _| view.obstacle().is_some_and(|text| text == "Its parts lie too deep in each other"))
    });
}

/// The library would read the new end alone, where the line at its start begins front matter, and end the window.
#[rstest]
#[case::line("Words.\n\n---", "\n```\n---\n")]
#[case::other_line("Words.\n\n+++", "\n```\n+++\n")]
#[case::part_of_a_line("Words.\n\n--", "-\n```\n---\n")]
#[case::nothing_yet("\n", "---\n```\n---\n")]
fn given_open_preview_when_its_text_grows_then_it_is_read_from_its_beginning(#[case] old: &str, #[case] new: &str) {
    // Given
    let mut shop = Shop::new(&[("README.md", old)]);
    let view = shop.open("README.md", None);
    shop.read_as(&view, Reading::Preview);

    // When
    let deep = format!("{}a{}", "*a ".repeat(3_000), "*".repeat(3_000));
    shop.others_write("README.md", &format!("{old}{new}{deep}\n"));

    // Then
    shop.wait_until_seen(&view, "*a *a");
}

/// Which place with the words is shown, and how many there are.
fn found(shop: &Shop, view: &Entity<FileView>) -> (usize, usize) {
    view.read_with(&shop.desk.cx, |view, _| view.preview().unwrap().found())
}

/// A long text in whose preview somebody looks for these words.
fn looking_for(words: &str) -> (Shop, Entity<FileView>) {
    let mut shop = Shop::new(&[("README.md", &long("# Shop"))]);
    let view = shop.open("README.md", None);
    shop.desk.press("cmd-f", "ctrl-f");
    shop.desk.write(words);
    shop.desk.settle();
    (shop, view)
}

#[test]
fn given_preview_when_looking_for_words_then_the_reader_goes_from_one_place_to_the_next_and_round() {
    // Given: twice for each of the parts 5 and 50 to 59.
    let (mut shop, view) = looking_for("PART 5");
    let first = found(&shop, &view);
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-find");

    // When
    shop.desk.press("enter", "enter");
    let next = found(&shop, &view);
    shop.desk.press("shift-enter", "shift-enter");
    shop.desk.press("shift-enter", "shift-enter");
    let last = found(&shop, &view);

    // Then
    assert_eq!((first, next, last), ((0, 22), (1, 22), (21, 22)));
    // The last one is far below what was seen at first.
    let (window, mut top) = (shop.desk.window.into(), 0);
    wait_for(&mut shop.desk.cx, "the last place", |cx| {
        cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
        shot(cx, window, "markdown-find-last");
        top = view.read_with(cx, |view, cx| view.preview().unwrap().scroll_top(cx).item_ix);
        top > 60
    });
}

#[test]
fn given_words_that_were_found_when_an_agent_writes_more_then_the_new_places_count_too() {
    // Given
    let (mut shop, view) = looking_for("part 5");

    // When
    shop.others_write("README.md", &format!("{}\nAbout part 5 again.\n", long("# Shop")));
    shop.wait_until_seen(&view, "again");
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-find-more");

    // Then
    assert_eq!(found(&shop, &view), (0, 23));
}

#[test]
fn given_words_that_were_found_when_pressing_escape_then_nothing_is_marked_and_the_text_has_the_keyboard() {
    // Given
    let (mut shop, view) = looking_for("part 5");

    // When
    shop.desk.press("escape", "escape");
    shop.desk.press("cmd-f", "ctrl-f");
    let again = found(&shop, &view);
    shop.desk.write("part 6");

    // Then
    assert_eq!((again, found(&shop, &view)), ((0, 0), (0, 2)));
}

#[test]
fn given_search_beside_the_source_when_pressing_escape_then_the_next_keys_are_not_typed_into_the_file() {
    // Given
    let mut shop = Shop::new(&[("README.md", &long("# Shop"))]);
    let view = shop.open("README.md", None);
    shop.read_as(&view, Reading::Both);
    shop.desk.click(MouseButton::Left, 900.0, 300.0);
    shop.desk.press("cmd-f", "ctrl-f");
    shop.desk.write("part 5");
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-find-beside");
    let during = found(&shop, &view);

    // When
    shop.desk.press("escape", "escape");
    shop.desk.write("x");
    shop.desk.settle();

    // Then
    let is_typed = view.read_with(&shop.desk.cx, |view, _| view.is_dirty());
    assert_eq!((during, found(&shop, &view), is_typed), ((0, 22), (0, 0), false));
}

#[test]
fn given_search_beside_a_terminal_when_the_preview_goes_while_somebody_types_there_then_they_keep_the_keyboard() {
    // Given
    let (mut shop, view) = looking_for("part 5");
    let other = Content::Terminal(SessionId::new("se_2"));
    let beside = |layout: &mut Layout| {
        layout.close(layout.find(&other).unwrap());
        layout.split(Edge::Right, other.clone());
    };
    let store = shop.desk.store.clone();
    store.update(&mut shop.desk.cx, |store, cx| store.change_layout(beside, cx));
    shop.desk.opened("se_2");
    shop.desk.click(MouseButton::Left, 1_000.0, 500.0);
    let window = shop.desk.window.into();
    let typing = shop.desk.cx.update_window(window, |_, window, cx| window.focused(cx)).unwrap();

    // When
    shop.others_write("README.md", &format!("{}a", "> ".repeat(3_000)));
    wait_for(&mut shop.desk.cx, "the reason", |cx| {
        shot(cx, window, "markdown-find-gone");
        view.read_with(cx, |view, _| view.obstacle().is_some())
    });
    shop.desk.settle();

    // Then
    let after = shop.desk.cx.update_window(window, |_, window, cx| window.focused(cx)).unwrap();
    assert!(typing.is_some() && after == typing);
}

#[test]
fn given_words_that_were_found_when_the_file_gets_another_name_then_they_are_still_found() {
    // Given
    let (mut shop, view) = looking_for("part 5");

    // When
    let (shell, window) = (shop.desk.shell(), shop.desk.window.into());
    let rename = |shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>| {
        shell.rename_file("README.md".into(), "ABOUT.md".into(), window, cx);
    };
    shop.desk
        .cx
        .update_window(window, |_, window, cx| shell.update(cx, |shell, cx| rename(shell, window, cx)))
        .unwrap();
    shop.desk.settle();
    shop.wait_until_seen(&view, "Text of part 5");

    // Then
    assert_eq!(found(&shop, &view), (0, 22));
}

#[test]
fn given_words_in_a_table_of_html_and_in_a_diagram_when_looking_for_them_then_only_what_is_seen_counts() {
    // Given
    let text = "# Way\n\n<table><tr><td>parcel</td><td>other</td></tr></table>\n\n```mermaid\nflowchart LR\n  parcel --> b\n```\n";
    let mut shop = Shop::new(&[("README.md", text)]);
    let view = shop.open("README.md", None);

    // When
    shop.desk.press("cmd-f", "ctrl-f");
    shop.desk.write("parcel");
    shop.desk.settle();
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-find-table");

    // Then
    assert_eq!(found(&shop, &view), (0, 1));
}

/// The bar above the text.
const CONTENTS: (f32, f32) = (1130.0, 82.0);
/// The row of a part beside it, after that of the title.
const PART_12: (f32, f32) = (1000.0, 430.0);

#[test]
fn given_contents_beside_a_text_when_clicking_a_heading_then_it_is_on_top() {
    // Given
    let mut shop = Shop::new(&[("README.md", &long("# Shop"))]);
    let view = shop.open("README.md", None);
    shop.desk.click(MouseButton::Left, CONTENTS.0, CONTENTS.1);
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-contents");

    // When
    shop.desk.click(MouseButton::Left, PART_12.0, PART_12.1);

    // Then: a heading and a text for each part, after the title.
    shop.wait_until_on_top(&view, 25, "markdown-contents-heading");
}

#[test]
fn given_diagram_with_a_mistake_when_an_agent_repairs_it_then_it_is_drawn() {
    // Given
    let block = |source: &str| format!("# Way\n\n```mermaid\n{source}\n```\n");
    let mut shop = Shop::new(&[("README.md", &block("this is no diagram"))]);
    let view = shop.open("README.md", None);
    let window = shop.desk.window.into();
    let is_refused = |cx: &gpui::HeadlessAppContext| {
        view.read_with(cx, |view, cx| view.preview().unwrap().diagram_trouble("this is no diagram", cx).is_some())
    };
    wait_for(&mut shop.desk.cx, "the reason", |cx| {
        shot(cx, window, "markdown-diagram-refused");
        is_refused(cx)
    });
    shot(&mut shop.desk.cx, window, "markdown-diagram-refused");

    // When
    let repaired = "flowchart LR\n  A[Cart] --> B[Pay]\n  style A fill:#00c800";
    shop.others_write("README.md", &block(repaired));

    // Then
    shop.wait_for_color(GREEN, LIGHT);
    shot(&mut shop.desk.cx, window, "markdown-diagram");
}

/// Without the program that draws, each of them fails at once.
#[test]
fn given_text_with_many_diagrams_that_cannot_be_drawn_when_opening_it_then_each_of_them_says_why() {
    // Given
    let block = |at: usize| format!("```mermaid\nflowchart LR\n  a{at} --> b\n```\n\n");
    let mut shop = Shop::new(&[("README.md", &(0..130).map(block).collect::<String>())]);
    shop.desk.cx.update(|cx| cx.set_global(Painter("/nowhere/killerwhale".into())));

    // When
    let view = shop.open("README.md", None);

    // Then
    let window = shop.desk.window.into();
    let source = |at: usize| format!("flowchart LR\n  a{at} --> b");
    wait_for(&mut shop.desk.cx, "all reasons", |cx| {
        shot(cx, window, "markdown-many-diagrams");
        view.read_with(cx, |view, cx| {
            view.preview().is_some_and(|preview| (0..130).all(|at| preview.diagram_trouble(&source(at), cx).is_some()))
        })
    });
}

#[test]
fn given_text_with_a_drawing_when_opening_it_then_the_drawing_is_shown() {
    // Given
    let drawing = "<svg xmlns='http://www.w3.org/2000/svg' width='60' height='40'><rect width='60' height='40' fill='#00c800'/></svg>";
    let mut shop = Shop::new(&[("README.md", "![a](docs/a.svg)\n"), ("docs/a.svg", drawing)]);

    // When
    shop.open("README.md", None);
    shop.wait_for_color(GREEN, LIGHT);
    let window = shop.desk.window.into();
    let picture = shot(&mut shop.desk.cx, window, "markdown-drawing");

    // Then
    // As large as it says, with two pixels for each point of the window.
    assert_eq!(picture.pixels().filter(|pixel| pixel.0[..3] == GREEN).count(), 120 * 80);
}

/// A README as projects on GitHub have it.
fn readme_with_html() -> Shop {
    let shop = Shop::new(&[("README.md", include_str!("fixtures/github.md")), ("docs/guide.md", "# Guide\n")]);
    let folder = shop.dir.path().join("docs");
    let save = |name: &str, width, height, color| {
        image::RgbImage::from_pixel(width, height, image::Rgb(color)).save(folder.join(name)).unwrap();
    };
    save("light.png", 240, 120, [40, 90, 200]);
    save("dark.png", 240, 120, [200, 90, 40]);
    save("badge.png", 90, 20, [60, 160, 60]);
    shop
}

/// Colors of the pictures in that README.
const LIGHT: [u8; 3] = [40, 90, 200];
const DARK: [u8; 3] = [200, 90, 40];

impl Shop {
    fn looks(&mut self, palette: Palette) {
        let window = self.desk.window.into();
        self.desk.cx.update_window(window, |_, window, cx| paint_window(palette, window, cx)).unwrap();
        self.desk.settle();
    }

    /// The next frame, after what is read beside the window has come.
    fn wait_until_gone(&mut self, view: &Entity<FileView>, text: &str) {
        wait_for(&mut self.desk.cx, text, |cx| {
            view.read_with(cx, |view, cx| view.preview().is_some_and(|preview| !preview.text(cx).contains(text)))
        });
        self.desk.settle();
    }
}

#[test]
fn given_readme_with_html_when_opening_it_then_its_parts_look_as_on_github() {
    // Given
    let mut shop = readme_with_html();

    // When
    let view = shop.open("README.md", None);
    let darks = shop.wait_for_color(LIGHT, DARK);

    // Then: the content of a closed part is not there, and the cells of a table are what is in them.
    let seen = shop.seen(&view);
    assert_eq!(darks, 0);
    assert!(seen.contains("From source\nAlready open\nInside of a paragraph with code."), "{seen}");
    assert!(seen.contains("Ada\tGrace\tMarkdown in a cell\nTwo columns wide\tOne"), "{seen}");
    assert!(!seen.contains("nobody should see"), "{seen}");
}

#[test]
fn given_picture_for_dark_pages_when_the_window_gets_dark_then_this_one_is_shown() {
    // Given
    let mut shop = readme_with_html();
    shop.open("README.md", None);
    shop.wait_for_color(LIGHT, DARK);

    // When
    shop.looks(Palette::dark());

    // Then
    shop.wait_for_color(DARK, LIGHT);
}

const FOLDED: &str =
    "<details>\n<summary>More</summary>\n\n## Hidden\n\nInside\n\n</details>\n\nBehind\n\n[To it](#hidden)\n";

#[test]
fn given_closed_part_when_clicking_on_its_summary_twice_then_it_opens_and_closes() {
    // Given
    let mut shop = Shop::new(&[("README.md", FOLDED)]);
    let view = shop.open("README.md", None);
    let closed = shop.seen(&view);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);
    shop.wait_until_seen(&view, "Inside");
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);

    // Then
    shop.wait_until_gone(&view, "Inside");
    assert_eq!(shop.seen(&view), closed);
    assert!(closed.contains("More\nBehind"), "{closed}");
}

#[test]
fn given_heading_in_a_closed_part_when_following_a_link_to_it_then_the_part_opens() {
    // Given
    let text = format!("[To it](#hidden)\n\n{FOLDED}");
    let mut shop = Shop::new(&[("README.md", &text)]);
    let view = shop.open("README.md", None);

    // When
    shop.desk.click(MouseButton::Left, FIRST_LINE.0, FIRST_LINE.1);

    // Then
    shop.wait_until_seen(&view, "Inside");
}

/// A web with one green picture, and what it was asked for.
fn web() -> (Web, Arc<Mutex<Vec<String>>>) {
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let own = asked.clone();
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(60, 40, image::Rgb(GREEN)).write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let bytes = bytes.into_inner();
    let answer = move |address: &str| {
        own.lock().unwrap().push(address.to_owned());
        address.ends_with("a.png").then(|| bytes.clone())
    };
    (Web(Arc::new(answer)), asked)
}

#[rstest]
#[case::for_this_text(|shop: &mut Shop| shop.desk.click(MouseButton::Left, LOAD.0, LOAD.1))]
#[case::for_all_of_them(|shop: &mut Shop| shop.desk.chooses(|settings| settings.edit.web_pictures = true))]
fn given_pictures_in_the_web_when_the_user_wants_them_then_they_are_loaded_and_not_before(#[case] want: fn(&mut Shop)) {
    // Given
    let text =
        "Shop\n\n![a](https://a.example/a.png)\n\n![b](https://a.example/b.png)\n\n![c](http://a.example/c.png)\n";
    let mut shop = Shop::new(&[("README.md", text)]);
    let (web, asked) = web();
    shop.desk.cx.update(|cx| cx.set_global(web));
    shop.open("README.md", None);
    shop.desk.pass(3_000);
    shot(&mut shop.desk.cx, shop.desk.window.into(), "markdown-web");
    let before = asked.lock().unwrap().clone();

    // When
    want(&mut shop);
    shop.wait_for_color(GREEN, LIGHT);
    shop.desk.pass(3_000);

    // Then: each once, and none without encryption.
    let mut asked = asked.lock().unwrap().clone();
    asked.sort();
    assert_eq!((before.len(), asked), (0, vec!["https://a.example/a.png".into(), "https://a.example/b.png".into()]));
}

#[test]
fn given_loaded_pictures_when_an_agent_adds_another_one_then_that_one_is_not_asked_for() {
    // Given
    let mut shop = Shop::new(&[("README.md", "Shop\n\n![a](https://a.example/a.png)\n")]);
    let (web, asked) = web();
    shop.desk.cx.update(|cx| cx.set_global(web));
    let view = shop.open("README.md", None);
    shop.desk.click(MouseButton::Left, LOAD.0, LOAD.1);
    shop.wait_for_color(GREEN, LIGHT);

    // When
    shop.others_write("README.md", "Shop\n\n![a](https://a.example/a.png)\n\nMore ![b](https://b.example/?secret)\n");
    shop.wait_until_seen(&view, "More");
    shop.wait_for_color(GREEN, LIGHT);
    shop.desk.pass(3_000);

    // Then
    assert_eq!(*asked.lock().unwrap(), ["https://a.example/a.png"]);
}

#[test]
fn given_picture_link_with_absolute_target_through_another_path_when_watching_then_it_is_watched() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](link.png)\n")]);
    let root = shop.dir.path().canonicalize().unwrap();
    let alias_dir = tempfile::tempdir().unwrap();
    let alias = alias_dir.path().join("alias");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    paint(root.join("real/a.png"), GREEN);
    std::os::unix::fs::symlink(alias.join("real/a.png"), root.join("link.png")).unwrap();
    shop.open("README.md", None);
    shop.desk.pass(150);

    // When
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the picture watch", |_| daemon.is_watching("link.png"));

    // Then
    assert!(daemon.watch_targets().is_some_and(|paths| paths.files.iter().any(|own| own == Path::new("link.png"))));
}

#[test]
fn given_preview_with_unusable_picture_paths_when_watching_then_only_watchable_paths_are_watched() {
    // Given
    let mut shop = Shop::new_watching(&[(
        "README.md",
        "![a](a.png)\n![missing](missing.png)\n![dangling](docs/logo.png)\n![bad](README.md/x.png)\n![git](.git/x.png)\n![gitlink](alias.png)\n![out](out.png)\n",
    )]);
    paint(shop.dir.path().join("a.png"), GREEN);
    std::fs::create_dir_all(shop.dir.path().join(".git")).unwrap();
    std::fs::create_dir(shop.dir.path().join("real")).unwrap();
    paint(shop.dir.path().join("real/logo.png"), GREEN);
    std::os::unix::fs::symlink("../real", shop.dir.path().join(".git/link")).unwrap();
    std::os::unix::fs::symlink(".git/link/logo.png", shop.dir.path().join("alias.png")).unwrap();
    std::os::unix::fs::symlink("../assets/logo.png", shop.dir.path().join("docs/logo.png")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("secret.png");
    paint(secret.clone(), [250, 0, 0]);
    std::os::unix::fs::symlink(&secret, shop.dir.path().join("out.png")).unwrap();
    shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the picture watch", |_| daemon.is_watching("a.png"));
    shop.desk.settle();

    // When
    let paths = daemon.watch_targets().unwrap();

    // Then
    let has = |path: &str| paths.files.iter().any(|own| own == Path::new(path));
    assert!(has("a.png") && has("missing.png") && has("docs/logo.png"), "{paths:?}");
    assert!(!has("README.md/x.png") && !has(".git/x.png") && !has("alias.png") && !has("out.png"), "{paths:?}");
}

#[test]
fn given_watch_refused_as_too_many_with_pictures_when_retried_then_the_file_is_watched_without_them() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    *shop.desk.daemon.watch_refusal_with.lock().unwrap() =
        Some((PathBuf::from("a.png"), Failure::new(FailureKind::TooMany, "too many paths are watched")));
    shop.open("README.md", None);
    shop.desk.pass(150);

    // When
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the watch without pictures", |_| {
        daemon.watch_attempts() >= 3 && daemon.is_watching("README.md") && !daemon.is_watching("a.png")
    });
    shop.desk.settle();

    // Then
    let paths = daemon.watch_targets().unwrap();
    assert!(paths.files.iter().any(|own| own == Path::new("README.md")), "{paths:?}");
    assert!(!paths.files.iter().any(|own| own == Path::new("a.png")), "{paths:?}");
}

#[test]
fn given_watch_refused_as_conflict_with_pictures_twice_when_retried_then_the_file_is_watched_without_them() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    *shop.desk.daemon.watch_refusal_with.lock().unwrap() =
        Some((PathBuf::from("a.png"), Failure::new(FailureKind::Conflict, "other watches hold the slots")));
    shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the refused picture watch", |_| daemon.watch_attempts() >= 2);

    // When
    shop.desk.pass(600);
    wait_for(&mut shop.desk.cx, "the watch without pictures", |_| {
        daemon.watch_attempts() >= 3 && daemon.is_watching("README.md") && !daemon.is_watching("a.png")
    });
    shop.desk.settle();

    // Then
    let paths = daemon.watch_targets().unwrap();
    assert!(paths.files.iter().any(|own| own == Path::new("README.md")), "{paths:?}");
    assert!(!paths.files.iter().any(|own| own == Path::new("a.png")), "{paths:?}");
}

#[test]
fn given_watch_refused_as_busy_with_pictures_when_retried_then_the_file_is_watched_without_them() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    *shop.desk.daemon.watch_refusal_with.lock().unwrap() =
        Some((PathBuf::from("a.png"), Failure::new(FailureKind::Busy, "too few descriptors remain for this watch")));
    shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();

    // When
    wait_for(&mut shop.desk.cx, "the watch without pictures", |_| {
        daemon.watch_attempts() >= 3 && daemon.is_watching("README.md") && !daemon.is_watching("a.png")
    });
    shop.desk.settle();

    // Then
    let paths = daemon.watch_targets().unwrap();
    assert!(paths.files.iter().any(|own| own == Path::new("README.md")), "{paths:?}");
    assert!(!paths.files.iter().any(|own| own == Path::new("a.png")), "{paths:?}");
}

#[test]
fn given_new_picture_when_the_replacement_watch_opens_then_open_files_are_looked_at_again() {
    // Given
    let mut shop = Shop::new_watching(&[("README.md", "![a](a.png)\n")]);
    paint(shop.dir.path().join("a.png"), GREEN);
    paint(shop.dir.path().join("b.png"), [250, 0, 0]);
    let view = shop.open("README.md", None);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the picture watch", |_| daemon.is_watching("a.png"));
    shop.desk.settle();
    shop.wait_for_color(GREEN, LIGHT);
    let (opened, gate) = std::sync::mpsc::channel();
    *shop.desk.daemon.watch_gate.lock().unwrap() = Some(gate);

    // When
    shop.others_write("README.md", "![a](a.png)\n\n![b](b.png)\n");
    shop.wait_for_color([250, 0, 0], LIGHT);
    shop.desk.pass(150);
    let daemon = shop.desk.daemon.clone();
    wait_for(&mut shop.desk.cx, "the blocked watch", |_| {
        daemon.watch_blocked.load(std::sync::atomic::Ordering::SeqCst)
    });
    std::fs::write(shop.dir.path().join("README.md"), "![a](a.png)\n\n![b](b.png)\n\nLater\n").unwrap();
    opened.send(()).unwrap();
    shop.wait_until_seen(&view, "Later");

    // Then
    assert!(shop.seen(&view).contains("Later"));
}
