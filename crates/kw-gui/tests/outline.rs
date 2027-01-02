//! The outline of a file: its list, its keys, and the names above the text.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, Entity, Focusable, MouseButton, Window};
use kw_app::api::{FileAnswer, FileAsk, FileState, Reply, Request, Seen};
use kw_core::layout::{Content, Edge, Layout};
use kw_core::path::FileName;
use kw_core::text::{Document, Form};
use kw_core::ui::Ui;
use kw_gui::editor::{FileView, Goal, OutlineStatus, Reading};
use kw_gui::shell::Shell;
use kw_gui::theme::{Palette, paint as paint_window};
use support::desk::{Desk, busy, desk_of, desk_with, selected};
use support::{shot, wait_for};

const CODE: &str = "class Login {\n    void redirect() {}\n    void save() {}\n}\n";

type Disk = Arc<Mutex<BTreeMap<PathBuf, String>>>;

struct Shop {
    desk: Desk,
    disk: Disk,
    lossy: Arc<AtomicBool>,
    binary: Arc<AtomicBool>,
}

fn number(text: &str) -> u64 {
    text.bytes().fold(7, |sum: u64, byte| sum.wrapping_mul(31).wrapping_add(u64::from(byte)))
}

fn state_of(disk: &Disk, seen: &Seen, is_lossy: bool, is_binary: bool) -> FileState {
    let disk = disk.lock().unwrap();
    let Some(text) = disk.get(&seen.path) else { return FileState::Missing };
    let mark = number(text);
    if seen.mark == Some(mark) {
        return FileState::Same;
    }
    if is_binary {
        return FileState::Binary { mark };
    }
    let document = Document { text: text.clone(), form: Form::default(), stamp: mark, is_lossy };
    FileState::Text { mark, document: Box::new(document) }
}

fn answer(disk: &Disk, lossy: &AtomicBool, binary: &AtomicBool, ask: &FileAsk) -> Option<FileAnswer> {
    let is_lossy = lossy.load(Ordering::Relaxed);
    let is_binary = binary.load(Ordering::Relaxed);
    match ask {
        FileAsk::Look { files, .. } => Some(FileAnswer::Look {
            folders: Vec::new(),
            files: files.iter().map(|seen| state_of(disk, seen, is_lossy, is_binary)).collect(),
        }),
        FileAsk::Save { path, text, .. } => {
            disk.lock().unwrap().insert(path.clone(), text.clone());
            let mark = number(text);
            Some(FileAnswer::Saved { stamp: mark, mark })
        }
        _ => None,
    }
}

fn quiet_state() -> serde_json::Value {
    let mut value = busy();
    value["agents"] = serde_json::json!([]);
    value
}

impl Shop {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with_lossy(files, false)
    }

    fn with_lossy(files: &[(&str, &str)], is_lossy: bool) -> Self {
        Self::of_size(files, is_lossy, None)
    }

    fn of_size(files: &[(&str, &str)], is_lossy: bool, size: Option<(f32, f32)>) -> Self {
        let disk: Disk =
            Arc::new(Mutex::new(files.iter().map(|(path, text)| (PathBuf::from(path), (*text).to_owned())).collect()));
        let own = disk.clone();
        let lossy = Arc::new(AtomicBool::new(is_lossy));
        let own_lossy = lossy.clone();
        let binary = Arc::new(AtomicBool::new(false));
        let own_binary = binary.clone();
        let ui = Ui { side: None, ..selected("ws_2") };
        let answer = move |request: &Request| match request {
            Request::Files { ask, .. } => {
                answer(&own, &own_lossy, &own_binary, ask).map(|answer| Ok(Reply::Files(answer)))
            }
            _ => None,
        };
        let mut desk = match size {
            Some(size) => desk_of(size, ui, quiet_state(), answer),
            None => desk_with(ui, quiet_state(), answer),
        };
        desk.opened("se_1");
        Self { desk, disk, lossy, binary }
    }

    fn open(&mut self, path: &str, goal: Option<Goal>) -> Entity<FileView> {
        let (shell, window) = (self.desk.shell(), self.desk.window.into());
        self.desk
            .cx
            .update_window(window, |_, window, cx| {
                shell.update(cx, |shell, cx| shell.open_file(path.into(), true, goal, window, cx));
            })
            .unwrap();
        let view = wait_for_view(&mut self.desk, &shell, path);
        let own = view.clone();
        let read = |window: &mut Window, cx: &mut App| {
            own.update(cx, |view, cx| view.read_as(Reading::Source, window, cx));
        };
        self.desk.cx.update_window(window, |_, window, cx| read(window, cx)).unwrap();
        view
    }

    fn wait_ready(&mut self, view: &Entity<FileView>) {
        wait_for(&mut self.desk.cx, "the outline", |cx| {
            view.read_with(cx, |view, _| view.outline_status() == OutlineStatus::Ready)
        });
        self.desk.settle();
    }

    fn wait_settled(&mut self, view: &Entity<FileView>) {
        wait_for(&mut self.desk.cx, "the outline", |cx| {
            view.read_with(cx, |view, _| view.outline_status() != OutlineStatus::Pending)
        });
        self.desk.settle();
    }

    fn others_write(&mut self, path: &str, text: &str) {
        self.disk.lock().unwrap().insert(PathBuf::from(path), text.to_owned());
        let shell = self.desk.shell();
        self.desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
        self.desk.settle();
    }

    fn saves(&self) -> usize {
        self.desk.daemon.count(|request| matches!(request, Request::Files { ask: FileAsk::Save { .. }, .. }))
    }

    fn paint(&mut self, palette: Palette) {
        let window = self.desk.window.into();
        self.desk.cx.update_window(window, |_, window, cx| paint_window(palette, window, cx)).unwrap();
        self.desk.settle();
    }
}

fn wait_for_view(desk: &mut Desk, shell: &Entity<Shell>, path: &str) -> Entity<FileView> {
    let (shell, window) = (shell.clone(), desk.window.into());
    let mut ready = None;
    wait_for(&mut desk.cx, path, |cx| {
        let view = cx
            .update_window(window, |_, window, cx| shell.update(cx, |shell, cx| shell.file_shown(window, cx)))
            .unwrap();
        let wanted = |view: &Entity<FileView>, cx: &App| {
            let view = view.read(cx);
            view.path == Path::new(path) && !view.is_loading()
        };
        ready = view.filter(|view| cx.update(|cx| wanted(view, cx)));
        ready.is_some()
    });
    ready.unwrap()
}

fn is_asking(desk: &Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking())
}

fn cursor(desk: &Desk, view: &Entity<FileView>) -> (u32, u32) {
    view.read_with(&desk.cx, |view, cx| {
        let at = view.editor().unwrap().read(cx).cursor_position();
        (at.line, at.character)
    })
}

fn is_focused(desk: &mut Desk, view: &Entity<FileView>) -> bool {
    desk.cx
        .update_window(desk.window.into(), |_, window, cx| {
            let focused = window.focused(cx);
            view.read_with(cx, |view, cx| focused == Some(view.focus_handle(cx)))
        })
        .unwrap()
}

fn is_dirty(desk: &Desk, view: &Entity<FileView>) -> bool {
    view.read_with(&desk.cx, |view, _| view.is_dirty())
}

fn first_code_row(picture: &image::RgbaImage) -> u32 {
    let right = picture.width().min(1600);
    let left = 560.min(right.saturating_sub(2));
    (120..500)
        .find(|y: &u32| {
            (left..right).step_by(2).any(|x| {
                let pixel = picture.get_pixel(x, *y);
                u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]) < 430
            })
        })
        .unwrap()
}

fn crumb_ink(picture: &image::RgbaImage, row: u32) -> (u32, u32) {
    let xs: Vec<u32> = (0..picture.width())
        .step_by(2)
        .filter(|x| {
            let pixel = picture.get_pixel(*x, row);
            u32::from(pixel[0]) + u32::from(pixel[1]) + u32::from(pixel[2]) < 520
        })
        .collect();
    (xs.first().copied().unwrap_or(0), xs.last().copied().unwrap_or(0))
}

fn ink_apart(one: image::Rgba<u8>, other: image::Rgba<u8>) -> u32 {
    (0..3).map(|at| u32::from(one[at]).abs_diff(u32::from(other[at]))).sum()
}

fn crumb_text_row(picture: &image::RgbaImage) -> u32 {
    let right = picture.width();
    let left = right.saturating_sub(600);
    (120..220)
        .find(|y| {
            let ground = picture.get_pixel(right / 2, *y);
            let count =
                (left..right).step_by(2).filter(|x| ink_apart(*picture.get_pixel(*x, *y), *ground) > 80).count();
            (4..120).contains(&count)
        })
        .unwrap_or(120)
}

fn crumb_text_span(picture: &image::RgbaImage, row: u32) -> (u32, u32) {
    let right = picture.width();
    let left = right.saturating_sub(600);
    let ground = picture.get_pixel(right / 2, row);
    let xs: Vec<u32> =
        (left..right).step_by(2).filter(|x| ink_apart(*picture.get_pixel(*x, row), *ground) > 80).collect();
    (xs.first().copied().unwrap_or(0), xs.last().copied().unwrap_or(0))
}

fn trouble(desk: &Desk) -> Option<String> {
    desk.shell().read_with(&desk.cx, |shell, _| shell.trouble().map(ToString::to_string))
}

fn large_rust_file(count: usize) -> String {
    let mut code = String::from("fn alpha() {}\n");
    for at in 0..count {
        code.push_str(&format!("fn filler{at}() {{}}\n"));
    }
    code
}

fn has_orange(picture: &image::RgbaImage) -> bool {
    picture.pixels().any(|pixel| {
        let [red, green, blue, _] = pixel.0;
        (red == 0xff && green == 0x7a && blue == 0x1a) || (red == 0x94 && green == 0x37 && blue == 0)
    })
}

fn open_outline(desk: &mut Desk) {
    desk.press("cmd-shift-o", "ctrl-shift-o");
}

#[test]
fn given_java_file_when_outline_is_used_from_the_keyboard_then_it_finds_moves_and_returns_to_the_text() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", None);
    shop.wait_ready(&view);

    // When
    open_outline(&mut shop.desk);
    let asking = is_asking(&shop.desk);
    shop.desk.write("redir");
    shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-search");
    shop.desk.press("enter", "enter");
    let moved = cursor(&shop.desk, &view);
    open_outline(&mut shop.desk);
    shop.desk.press("escape", "escape");
    shop.desk.write("x");
    let dirty = is_dirty(&shop.desk, &view);
    let focused = is_focused(&mut shop.desk, &view);

    // Then
    assert_eq!((asking, moved, is_asking(&shop.desk), dirty, focused), (true, (1, 9), false, true, true));
}

#[test]
fn given_two_same_names_when_stepping_down_the_outline_then_the_second_declaration_is_used() {
    // Given
    let code = "class A {\n  void run() {}\n}\nclass B {\n  void run() {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", code)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");

    // When
    shop.desk.press("down", "down");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (4, 7));
}

#[test]
fn given_text_changed_while_the_list_is_open_when_enter_is_pressed_then_the_declaration_is_found_where_it_moved() {
    // Given
    let mut shop = Shop::new(&[("src/lib.rs", "fn target() {}\n")]);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("target");

    // When
    shop.others_write("src/lib.rs", "// first\n// second\nfn target() {}\n");
    wait_for(&mut shop.desk.cx, "the moved declaration", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().and_then(|outline| outline.symbols.first()).is_some_and(|symbol| symbol.line == 3)
        })
    });
    shop.desk.press("enter", "enter");
    wait_for(&mut shop.desk.cx, "the moved cursor", |cx| {
        let view = view.read_with(cx, |view, cx| {
            let at = view.editor().unwrap().read(cx).cursor_position();
            (at.line, at.character)
        });
        view == (2, 3)
    });

    // Then
    assert_eq!(cursor(&shop.desk, &view), (2, 3));
}

#[test]
fn given_unsaved_text_when_opening_the_outline_then_it_lists_the_new_declaration_and_saves_nothing() {
    // Given
    let mut shop = Shop::new(&[("src/lib.rs", "fn one() {}\n")]);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);

    // When
    shop.desk.write("fn added() {}\n");
    wait_for(&mut shop.desk.cx, "the new outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.iter().any(|symbol| symbol.name == "added"))
        })
    });
    open_outline(&mut shop.desk);
    shop.desk.write("added");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (0, 3));
    assert!(is_dirty(&shop.desk, &view));
    assert_eq!(shop.saves(), 0);
}

#[test]
fn given_file_that_is_not_utf8_when_the_outline_is_used_then_it_still_moves() {
    // Given
    let mut shop = Shop::with_lossy(&[("src/lib.rs", "fn caf\u{fffd}() {}\n")], true);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);

    // When
    open_outline(&mut shop.desk);
    shop.desk.write("caf");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (0, 3));
}

#[test]
fn given_unsupported_file_when_opening_the_outline_then_it_says_so() {
    // Given
    let mut shop = Shop::new(&[("notes.txt", "just words\n")]);
    let view = shop.open("notes.txt", None);
    shop.wait_settled(&view);

    // When
    open_outline(&mut shop.desk);
    let picture = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-unsupported");
    let asking = is_asking(&shop.desk);

    // Then
    assert!(asking);
    assert!(picture.width() > 0);
    assert_eq!(view.read_with(&shop.desk.cx, |view, _| view.outline_language()), None);
}

#[test]
fn given_markdown_file_when_it_is_open_then_it_has_no_outline() {
    // Given
    let mut shop = Shop::new(&[("README.md", "# Shop\n\nWords.\n")]);
    let view = shop.open("README.md", None);
    shop.wait_settled(&view);

    // When
    let status = view.read_with(&shop.desk.cx, |view, _| view.outline_status());

    // Then
    assert_eq!(status, OutlineStatus::Unsupported);
}

#[test]
fn given_empty_file_when_opening_the_outline_then_it_has_no_declarations() {
    // Given
    let mut shop = Shop::new(&[("src/empty.rs", "")]);
    let view = shop.open("src/empty.rs", None);
    shop.wait_ready(&view);

    // When
    open_outline(&mut shop.desk);
    let picture = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-empty");
    let symbols = view.read_with(&shop.desk.cx, |view, _| view.outline().map(|outline| outline.symbols.len()));

    // Then
    assert_eq!(symbols, Some(0));
    assert!(is_asking(&shop.desk));
    assert!(picture.width() > 0);
}

#[test]
fn given_cursor_inside_a_method_when_the_window_changes_between_light_and_dark_then_the_crumb_is_drawn_without_orange()
{
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", Some(Goal { line: 2, part: Some((9, 9)) }));
    shop.wait_ready(&view);

    // When
    let light = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-light");
    shop.paint(Palette::dark());
    let dark = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-dark");

    // Then
    let light_row = crumb_text_row(&light);
    let dark_row = crumb_text_row(&dark);
    let (light_left, light_right) = crumb_text_span(&light, light_row);
    let (dark_left, dark_right) = crumb_text_span(&dark, dark_row);
    assert_eq!(cursor(&shop.desk, &view), (1, 9));
    assert!(light != dark);
    assert!(light_right > light_left + 20, "light crumb {light_left}..{light_right}");
    assert!(dark_right > dark_left + 20, "dark crumb {dark_left}..{dark_right}");
    assert!(!has_orange(&light) && !has_orange(&dark));
}

#[test]
fn given_a_long_chain_of_names_when_the_tab_is_narrow_then_the_outer_names_are_dropped_first() {
    // Given
    let code = "class AuthenticationController {\n    class RequestHandlerPipeline {\n        void handleRedirect() {}\n    }\n}\n";
    let mut wide = Shop::new(&[("src/AuthenticationController.java", code)]);
    let wide_view = wide.open("src/AuthenticationController.java", Some(Goal { line: 3, part: Some((13, 13)) }));
    wide.wait_ready(&wide_view);
    let wide_picture = shot(&mut wide.desk.cx, wide.desk.window.into(), "outline-crumb-wide");
    let wide_row = first_code_row(&wide_picture) - 44;
    let (wide_left, wide_right) = crumb_ink(&wide_picture, wide_row + 8);
    let mut narrow = Shop::of_size(&[("src/AuthenticationController.java", code)], false, Some((360.0, 720.0)));
    let narrow_view = narrow.open("src/AuthenticationController.java", Some(Goal { line: 3, part: Some((13, 13)) }));
    narrow.wait_ready(&narrow_view);

    // When
    let narrow_picture = shot(&mut narrow.desk.cx, narrow.desk.window.into(), "outline-crumb-narrow");
    let narrow_row = first_code_row(&narrow_picture) - 44;
    let (narrow_left, narrow_right) = crumb_ink(&narrow_picture, narrow_row + 8);

    // Then
    let wide_span = wide_right - wide_left;
    let narrow_span = narrow_right - narrow_left;
    let wide_edge = wide_picture.width() - 1 - wide_right;
    let narrow_edge = narrow_picture.width() - 1 - narrow_right;
    assert_eq!(cursor(&narrow.desk, &narrow_view), (2, 13));
    assert!(narrow_span < wide_span, "wide spans {wide_span}, narrow {narrow_span}");
    assert_eq!(wide_edge, narrow_edge);
}

#[test]
fn given_same_file_in_two_split_views_when_the_cursor_is_inside_a_method_then_it_can_be_shown_twice() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", Some(Goal { line: 2, part: Some((9, 9)) }));
    shop.wait_ready(&view);
    let file = Content::File(FileName(PathBuf::from("src/Login.java")));
    let beside = |layout: &mut Layout| {
        layout.split(Edge::Right, file.clone());
    };
    let store = shop.desk.store.clone();
    store.update(&mut shop.desk.cx, |store, cx| store.change_layout(beside, cx));

    // When
    let picture = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-side-by-side");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (1, 9));
    assert!(picture.width() > 0);
}

#[test]
fn given_cursor_outside_and_inside_a_method_when_the_text_is_shown_then_it_stays_at_the_same_height() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", Some(Goal { line: 1, part: Some((0, 0)) }));
    shop.wait_ready(&view);
    let outside = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-outside");

    // When
    let window = shop.desk.window.into();
    shop.desk
        .cx
        .update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.go(Goal { line: 2, part: Some((9, 9)) }, window, cx));
        })
        .unwrap();
    let inside = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-inside");

    // Then
    assert_eq!(first_code_row(&outside), first_code_row(&inside));
}

#[test]
fn given_unsupported_file_when_it_is_shown_then_the_text_starts_higher_without_an_outline_row() {
    // Given
    let mut java = Shop::new(&[("src/Login.java", CODE)]);
    let java_view = java.open("src/Login.java", None);
    java.wait_ready(&java_view);
    let with_row = shot(&mut java.desk.cx, java.desk.window.into(), "outline-row-present");
    let mut text = Shop::new(&[("notes.txt", CODE)]);
    let text_view = text.open("notes.txt", None);
    text.wait_settled(&text_view);

    // When
    let without_row = shot(&mut text.desk.cx, text.desk.window.into(), "outline-row-absent");

    // Then
    assert_eq!(first_code_row(&with_row), first_code_row(&without_row) + 44);
}

#[test]
fn given_the_outline_list_when_clicking_a_row_then_the_file_goes_there() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("save");
    let picture = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-click");

    // When
    let _ = picture;
    shop.desk.settle();
    shop.desk.click(MouseButton::Left, 590.0, 146.0);

    // Then
    assert_eq!((is_asking(&shop.desk), cursor(&shop.desk, &view)), (false, (2, 9)));
}

#[test]
fn given_cursor_in_a_method_when_clicking_the_crumb_then_the_cursor_goes_to_its_name() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", Some(Goal { line: 2, part: Some((20, 20)) }));
    shop.wait_ready(&view);
    let picture = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-crumb-click");
    let row = crumb_text_row(&picture);
    let (left, right) = crumb_text_span(&picture, row);

    // When
    shop.desk.click(MouseButton::Left, (right as f32 - 8.0) / 2.0, (row as f32 + 6.0) / 2.0);

    // Then
    assert!(right > left + 20);
    assert_eq!(cursor(&shop.desk, &view), (1, 9));
}

#[test]
fn given_an_overload_inserted_while_the_list_is_open_when_accepting_then_the_chosen_signature_is_used() {
    // Given
    let before = "class A {\n  void run(int x) {}\n  void run(String s) {}\n}\n";
    let after = "class A {\n  void run(int x) {}\n  void run(boolean b) {}\n  void run(String s) {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", before)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    let wanted = view.read_with(&shop.desk.cx, |view, _| {
        let outline = view.outline().unwrap();
        let at = outline.symbols.iter().position(|symbol| symbol.name == "run" && symbol.line == 3).unwrap();
        outline.identity(at).unwrap()
    });
    shop.others_write("src/A.java", after);
    wait_for(&mut shop.desk.cx, "the new overloads", |cx| {
        view.read_with(cx, |view, _| {
            view.outline()
                .is_some_and(|outline| outline.symbols.iter().any(|symbol| symbol.name == "run" && symbol.line == 4))
        })
    });

    // When
    let target = view.clone();
    let window = shop.desk.window.into();
    shop.desk
        .cx
        .update_window(window, move |_, window, cx| {
            target.update(cx, |view, cx| view.go_to_outline_identity(wanted, window, cx));
        })
        .unwrap();
    shop.desk.settle();

    // Then
    assert_eq!(cursor(&shop.desk, &view), (3, 7));
}

#[test]
fn given_a_lossy_file_reloaded_as_utf8_while_the_list_is_open_when_searching_then_the_new_declarations_are_used() {
    // Given
    let mut shop = Shop::with_lossy(&[("src/lib.rs", "fn caf\u{fffd}() {}\n")], true);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.lossy.store(false, Ordering::Relaxed);
    shop.others_write("src/lib.rs", "fn fresh() {}\n");
    wait_for(&mut shop.desk.cx, "the reloaded outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.iter().any(|symbol| symbol.name == "fresh"))
        })
    });
    shop.desk.settle();

    // When
    shop.desk.write("fresh");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (0, 3));
}

#[test]
fn given_a_declaration_gone_from_the_file_when_going_to_it_then_it_says_so_and_focuses_the_text() {
    // Given
    let mut shop = Shop::new(&[("src/lib.rs", "fn target() {}\n")]);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);
    let wanted = view.read_with(&shop.desk.cx, |view, _| {
        let outline = view.outline().unwrap();
        let at = outline.symbols.iter().position(|symbol| symbol.name == "target").unwrap();
        outline.identity(at).unwrap()
    });
    open_outline(&mut shop.desk);
    shop.others_write("src/lib.rs", "fn other() {}\n");
    wait_for(&mut shop.desk.cx, "the replacement declaration", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.iter().any(|symbol| symbol.name == "other"))
        })
    });

    // When
    let target = view.clone();
    let window = shop.desk.window.into();
    shop.desk
        .cx
        .update_window(window, move |_, window, cx| {
            target.update(cx, |view, cx| view.go_to_outline_identity(wanted, window, cx));
        })
        .unwrap();
    shop.desk.settle();

    // Then
    assert_eq!(trouble(&shop.desk).as_deref(), Some("That declaration is not there any more"));
    assert!(is_focused(&mut shop.desk, &view));
}

#[test]
fn given_a_large_file_being_read_after_an_edit_when_the_old_outline_is_stale_then_the_crumb_is_empty_until_ready() {
    // Given
    let code = large_rust_file(40_000);
    let mut shop = Shop::new(&[("src/large.rs", &code)]);
    let view = shop.open("src/large.rs", Some(Goal { line: 1, part: Some((3, 3)) }));
    shop.wait_ready(&view);
    let before = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-crumb-large");
    let row = crumb_text_row(&before);
    let (left, right) = crumb_text_span(&before, row);

    // When
    shop.desk.write("x");
    let after = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-crumb-pending");
    let (new_left, new_right) = crumb_text_span(&after, row);

    // Then
    assert!(right > left + 20, "crumb before {left}..{right}");
    assert_eq!((new_left, new_right), (0, 0));
}

#[test]
fn given_a_selected_overload_when_the_outline_refreshes_then_the_same_declaration_stays_chosen() {
    // Given
    let before = "class A {\n  void run(int x) {}\n  void run(String s) {}\n}\n";
    let after = "// note\nclass A {\n  void run(int x) {}\n  void run(String s) {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", before)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.desk.press("down", "down");
    shop.others_write("src/A.java", after);
    wait_for(&mut shop.desk.cx, "the moved outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().and_then(|outline| outline.symbols.first()).is_some_and(|symbol| symbol.line == 2)
        })
    });
    shop.desk.settle();

    // When
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!(cursor(&shop.desk, &view), (3, 7));
}

#[test]
fn given_a_chosen_declaration_that_vanished_on_refresh_when_enter_is_pressed_then_a_new_choice_is_needed() {
    // Given
    let before = "class A {\n  void run(int x) {}\n  void run(String s) {}\n}\n";
    let after = "class A {\n  void run(int x) {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", before)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.desk.press("down", "down");
    shop.others_write("src/A.java", after);
    wait_for(&mut shop.desk.cx, "the shorter outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline()
                .is_some_and(|outline| outline.symbols.iter().filter(|symbol| symbol.name == "run").count() == 1)
        })
    });
    shop.desk.settle();

    // When
    shop.desk.press("enter", "enter");
    let still_asking = is_asking(&shop.desk);
    let unmoved = cursor(&shop.desk, &view);
    shop.desk.press("down", "down");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!((still_asking, unmoved), (true, (0, 0)));
    assert_eq!((is_asking(&shop.desk), cursor(&shop.desk, &view)), (false, (1, 7)));
}

#[test]
fn given_an_open_outline_when_the_file_becomes_binary_then_the_old_declarations_cannot_be_chosen() {
    // Given
    let mut shop = Shop::new(&[("src/lib.rs", "fn old() {}\n")]);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.binary.store(true, Ordering::Relaxed);
    shop.others_write("src/lib.rs", "\u{0}");
    wait_for(&mut shop.desk.cx, "the unreadable file", |cx| {
        view.read_with(cx, |view, _| {
            view.outline_status() == OutlineStatus::Unavailable && view.outline_snapshot().is_none()
        })
    });
    shop.desk.settle();

    // When
    shop.desk.write("old");
    shop.desk.press("enter", "enter");

    // Then
    assert!(is_asking(&shop.desk));
    assert!(view.read_with(&shop.desk.cx, |view, _| view.editor().is_none()));
}

#[test]
fn given_a_jump_waiting_for_a_reading_when_the_user_types_then_the_waiting_jump_is_dropped() {
    // Given
    let code = large_rust_file(40_000);
    let mut shop = Shop::new(&[("src/large.rs", &code)]);
    let view = shop.open("src/large.rs", Some(Goal { line: 1, part: Some((0, 0)) }));
    shop.wait_ready(&view);
    let wanted = view.read_with(&shop.desk.cx, |view, _| {
        let outline = view.outline().unwrap();
        let at = outline.symbols.iter().position(|symbol| symbol.name == "filler5").unwrap();
        outline.identity(at).unwrap()
    });
    shop.desk.write(" ");
    let target = view.clone();
    let window = shop.desk.window.into();
    shop.desk
        .cx
        .update_window(window, move |_, window, cx| {
            target.update(cx, |view, cx| view.go_to_outline_identity(wanted, window, cx));
        })
        .unwrap();

    // When
    shop.desk.write("z");
    wait_for(&mut shop.desk.cx, "the new outline", |cx| {
        view.read_with(cx, |view, _| view.outline_status() == OutlineStatus::Ready)
    });
    shop.desk.settle();

    // Then
    assert_eq!(cursor(&shop.desk, &view), (0, 2));
}

#[test]
fn given_an_identical_declaration_inserted_when_the_outline_refreshes_then_the_choice_is_cleared() {
    // Given
    let before = "class A {\n  void run() {}\n}\n";
    let after = "class A {\n  void run() {}\n  void run() {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", before)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.others_write("src/A.java", after);
    wait_for(&mut shop.desk.cx, "the doubled outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline()
                .is_some_and(|outline| outline.symbols.iter().filter(|symbol| symbol.name == "run").count() == 2)
        })
    });
    shop.desk.settle();

    // When
    shop.desk.press("enter", "enter");

    // Then
    assert!(is_asking(&shop.desk));
    assert_eq!(cursor(&shop.desk, &view), (0, 0));
}

#[test]
fn given_two_identical_reopened_ruby_methods_when_one_is_deleted_then_the_choice_is_cleared() {
    // Given
    let before = "class C\n  def run()\n  end\nend\nclass C\n  def run()\n  end\nend\n";
    let after = "class C\n  def run()\n  end\nend\n";
    let mut shop = Shop::new(&[("src/lib.rb", before)]);
    let view = shop.open("src/lib.rb", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.others_write("src/lib.rb", after);
    wait_for(&mut shop.desk.cx, "the shorter outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline()
                .is_some_and(|outline| outline.symbols.iter().filter(|symbol| symbol.name == "run").count() == 1)
        })
    });
    shop.desk.settle();

    // When
    shop.desk.press("enter", "enter");
    let still_asking = is_asking(&shop.desk);
    let unmoved = cursor(&shop.desk, &view);
    shop.desk.press("down", "down");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!((still_asking, unmoved), (true, (0, 0)));
    assert_eq!((is_asking(&shop.desk), cursor(&shop.desk, &view)), (false, (1, 6)));
}

#[test]
fn given_chosen_declaration_lost_when_a_new_one_arrives_later_then_the_list_waits_for_a_choice() {
    // Given
    let before = "class A {\n  void run() {}\n}\n";
    let empty = "class A {}\n";
    let after = "class A {\n  void run(int x) {}\n}\n";
    let mut shop = Shop::new(&[("src/A.java", before)]);
    let view = shop.open("src/A.java", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.others_write("src/A.java", empty);
    wait_for(&mut shop.desk.cx, "the empty outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.iter().all(|symbol| symbol.name != "run"))
        })
    });
    shop.desk.settle();
    shop.others_write("src/A.java", after);
    wait_for(&mut shop.desk.cx, "the new declaration", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.iter().any(|symbol| symbol.name == "run"))
        })
    });
    shop.desk.settle();

    // When
    shop.desk.press("enter", "enter");
    let still_asking = is_asking(&shop.desk);
    let unmoved = cursor(&shop.desk, &view);
    shop.desk.press("down", "down");
    shop.desk.press("enter", "enter");

    // Then
    assert_eq!((still_asking, unmoved), (true, (0, 0)));
    assert_eq!((is_asking(&shop.desk), cursor(&shop.desk, &view)), (false, (1, 7)));
}

#[test]
fn given_identical_declarations_on_one_line_when_text_before_them_changes_then_the_old_byte_does_not_pick_another() {
    // Given
    let before = "fn run() {} fn run() {}\n";
    let after = "/*12345678*/fn run() {} fn run() {}\n";
    let mut shop = Shop::new(&[("src/lib.rs", before)]);
    let view = shop.open("src/lib.rs", None);
    shop.wait_ready(&view);
    let wanted = view.read_with(&shop.desk.cx, |view, _| {
        let outline = view.outline().unwrap();
        let at = outline.symbols.iter().position(|symbol| symbol.name == "run" && symbol.at == 15).unwrap();
        outline.identity(at).unwrap()
    });
    shop.others_write("src/lib.rs", after);
    wait_for(&mut shop.desk.cx, "the shifted outline", |cx| {
        view.read_with(cx, |view, _| {
            view.outline().is_some_and(|outline| outline.symbols.first().is_some_and(|symbol| symbol.at == 15))
        })
    });
    shop.desk.settle();

    // When
    let target = view.clone();
    let window = shop.desk.window.into();
    shop.desk
        .cx
        .update_window(window, move |_, window, cx| {
            target.update(cx, |view, cx| view.go_to_outline_identity(wanted, window, cx));
        })
        .unwrap();
    shop.desk.settle();

    // Then
    assert_eq!(trouble(&shop.desk).as_deref(), Some("That declaration is not there any more"));
    assert_eq!(cursor(&shop.desk, &view), (0, 0));
}

fn ruby_twins_before_and_after(fillers: usize) -> (String, String) {
    let mut before = String::from("class C\n  def run()\n  end\nend\nclass C\n  def run()\n  end\nend\n");
    let mut after = String::from("class C\n  def run()\n  end\nend\n");
    for at in 0..fillers {
        let filler = format!("class F{at}\nend\n");
        before.push_str(&filler);
        after.push_str(&filler);
    }
    (before, after)
}

#[test]
fn given_second_of_two_identical_methods_deleted_when_accepted_while_reading_then_the_first_is_not_chosen() {
    // Given
    let (before, after) = ruby_twins_before_and_after(60_000);
    let mut shop = Shop::new(&[("src/lib.rb", &before)]);
    let view = shop.open("src/lib.rb", None);
    shop.wait_ready(&view);
    open_outline(&mut shop.desk);
    shop.desk.write("run");
    shop.desk.press("down", "down");
    shop.disk.lock().unwrap().insert(PathBuf::from("src/lib.rb"), after);
    let shell = shop.desk.shell();
    shop.desk.cx.update(|cx| shell.update(cx, |shell, cx| shell.look_at_files(cx)));
    wait_for(&mut shop.desk.cx, "the pending outline", |cx| {
        view.read_with(cx, |view, _| view.outline_status() == OutlineStatus::Pending)
    });

    // When
    shop.desk.press("enter", "enter");
    wait_for(&mut shop.desk.cx, "the new outline", |cx| {
        view.read_with(cx, |view, _| view.outline_status() == OutlineStatus::Ready)
    });
    shop.desk.settle();

    // Then
    assert_eq!(trouble(&shop.desk).as_deref(), Some("That declaration is not there any more"));
    assert_eq!(cursor(&shop.desk, &view), (0, 0));
}

#[test]
fn given_selection_ending_inside_the_second_method_when_showing_the_crumb_then_it_uses_the_caret_method() {
    // Given
    let mut shop = Shop::new(&[("src/Login.java", CODE)]);
    let view = shop.open("src/Login.java", Some(Goal { line: 3, part: Some((9, 9)) }));
    shop.wait_ready(&view);
    let expected = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-crumb-caret-expected");
    let expected_row = crumb_text_row(&expected);
    let expected_span = crumb_text_span(&expected, expected_row);
    let start = CODE.find("redirect").unwrap() + 2;
    let end = CODE.find("save").unwrap() + 2;
    let editor = view.read_with(&shop.desk.cx, |view, _| view.editor().unwrap().clone());

    // When
    shop.desk.cx.update(|cx| editor.update(cx, |editor, cx| editor.set_selected_range(start..end, cx)));
    shop.desk.cx.run_until_parked();
    let selected = shot(&mut shop.desk.cx, shop.desk.window.into(), "outline-crumb-selection");

    // Then
    let selected_row = crumb_text_row(&selected);
    let selected_span = crumb_text_span(&selected, selected_row);
    assert_eq!(selected_span, expected_span);
}
