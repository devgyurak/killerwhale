//! Looks for text in all files of the selected workspace.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Subscription, Task, Window, div, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use kw_app::api::{FileAnswer, FileAsk};
use kw_core::files::{Cut, Found, FoundLine, Search};
use kw_core::id::WorkspaceId;

use crate::assets::arrow;
use crate::editor::Goal;
use crate::file_icons::file_icon;
use crate::files::Files;
use crate::store::Store;
use crate::theme::{self, Palette, dp};
use crate::words::Hinted;

const ROW: f32 = 22.0;
const WAIT: Duration = Duration::from_millis(300);
/// Fewer letters are found nearly everywhere.
const LEAST: usize = 2;
const MATCH_CASE: usize = 0;
const WHOLE_WORD: usize = 1;
const REGEX: usize = 2;

pub enum FinderSignal {
    Open { path: PathBuf, goal: Goal },
}

#[derive(Default)]
enum State {
    #[default]
    Nothing,
    Searching,
    Found(Rc<Found>),
    Failed(String),
}

/// A row of the results.
#[derive(Clone, Copy)]
enum Line {
    File(usize),
    Found(usize, usize),
}

pub struct Finder {
    store: Entity<Store>,
    files: Entity<Files>,
    shown: Option<WorkspaceId>,
    text: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    options: [bool; 3],
    state: State,
    folded: HashSet<usize>,
    searching: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FinderSignal> for Finder {}

impl Focusable for Finder {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.text.focus_handle(cx)
    }
}

/// The place of the first match in the file, for the editor.
fn goal(line: &FoundLine) -> Goal {
    let letters = |to: u32| {
        let count = line.text.get(..to as usize).unwrap_or_default().chars().count();
        line.skipped.saturating_add(u32::try_from(count).unwrap_or(u32::MAX))
    };
    let part = line.matches.first().map(|(start, end)| (letters(*start), letters(*end)));
    Goal { line: line.number, part }
}

impl Finder {
    pub fn new(store: Entity<Store>, files: Entity<Files>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).hinted(hint, window, cx))
        };
        let text = field(later!("Search"), window, cx);
        let include = field(later!("Files to include, e.g. *.ts, src/**"), window, cx);
        let exclude = field(later!("Files to exclude"), window, cx);
        let mut subscriptions = vec![cx.observe(&store, |finder, _, cx| {
            let shown = finder.store.read(cx).selected().map(|workspace| workspace.id.clone());
            if finder.shown != shown {
                finder.shown = shown;
                finder.search(Duration::ZERO, cx);
            }
        })];
        for input in [&text, &include, &exclude] {
            subscriptions.push(cx.subscribe(input, |finder, _, event, cx| match event {
                InputEvent::Change => finder.search(WAIT, cx),
                InputEvent::PressEnter { .. } => finder.search(Duration::ZERO, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            }));
        }
        let shown = store.read(cx).selected().map(|workspace| workspace.id.clone());
        Self {
            store,
            files,
            shown,
            text,
            include,
            exclude,
            options: [false; 3],
            state: State::Nothing,
            folded: HashSet::new(),
            searching: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn found(&self) -> Option<&Found> {
        match &self.state {
            State::Found(found) => Some(found),
            _ => None,
        }
    }

    /// Searches below this folder.
    pub fn look_in(&mut self, folder: &std::path::Path, window: &mut Window, cx: &mut Context<Self>) {
        let pattern = folder_pattern(&folder.to_string_lossy());
        self.include.update(cx, |input, cx| input.set_value(pattern, window, cx));
        window.focus(&self.focus_handle(cx), cx);
        self.search(Duration::ZERO, cx);
    }

    fn question(&self, cx: &App) -> Search {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        Search {
            text: value(&self.text),
            is_regex: self.options[REGEX],
            match_case: self.options[MATCH_CASE],
            whole_word: self.options[WHOLE_WORD],
            include: value(&self.include),
            exclude: value(&self.exclude),
        }
    }

    fn search(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let search = self.question(cx);
        let workspace = self.shown.clone().filter(|_| search.text.chars().count() >= LEAST);
        let Some(workspace) = workspace else {
            (self.state, self.searching) = (State::Nothing, None);
            return cx.notify();
        };
        // The one before is dropped with its task, and the daemon ends it.
        self.searching = Some(cx.spawn(async move |finder, cx| {
            cx.background_executor().timer(wait).await;
            let Ok(answer) = finder.update(cx, |finder, cx| {
                if !matches!(finder.state, State::Found(_)) {
                    finder.state = State::Searching;
                    cx.notify();
                }
                finder.files.update(cx, |files, cx| files.ask(workspace, FileAsk::Search { search }, cx))
            }) else {
                return;
            };
            let answer = answer.await;
            // Nobody waits for it when the window is gone.
            let _ = finder.update(cx, |finder, cx| {
                finder.folded.clear();
                finder.state = match answer {
                    Ok(FileAnswer::Found(found)) => State::Found(Rc::new(found)),
                    Ok(_) => State::Failed(t!("the daemon gave an answer to something else").to_owned()),
                    Err(why) => State::Failed(why),
                };
                cx.notify();
            });
        }));
    }

    fn option(&self, which: usize, label: &'static str, hint: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let is_on = self.options[which];
        div()
            .id(hint)
            .flex_none()
            .px(dp(5.0))
            .py(px(1.0))
            .border_1()
            .rounded(theme::ROUND)
            .border_color(if is_on { palette.text } else { palette.line })
            .text_size(theme::SMALL)
            .text_color(if is_on { palette.text } else { palette.dim })
            .cursor_pointer()
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(hint).build(window, cx))
            .on_click(cx.listener(move |finder, _, _, cx| {
                finder.options[which] = !finder.options[which];
                finder.search(Duration::ZERO, cx);
                cx.notify();
            }))
            .child(label)
    }

    fn lines(&self, found: &Found) -> Vec<Line> {
        let mut lines = Vec::new();
        for (at, file) in found.files.iter().enumerate() {
            lines.push(Line::File(at));
            if !self.folded.contains(&at) {
                lines.extend((0..file.lines.len()).map(|line| Line::Found(at, line)));
            }
        }
        lines
    }

    fn line(&self, found: &Found, line: Line, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let row = div().w_full().flex().items_center().gap(dp(6.0)).h(dp(ROW)).pr(dp(10.0)).text_size(theme::BODY);
        match line {
            Line::File(at) => {
                let file = &found.files[at];
                let name = file.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let folder = file.path.parent().map(|folder| folder.display().to_string()).unwrap_or_default();
                let sign = arrow(!self.folded.contains(&at), dp(12.0), palette.dim);
                row.id(("found-file", at))
                    .pl(dp(10.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.hover))
                    .on_click(cx.listener(move |finder, _, _, cx| {
                        if !finder.folded.remove(&at) {
                            finder.folded.insert(at);
                        }
                        cx.notify();
                    }))
                    .child(sign)
                    .child(file_icon(&file.path, palette.dim))
                    .child(div().flex_none().max_w(dp(200.0)).truncate().font_weight(FontWeight::MEDIUM).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::SMALL)
                            .text_color(palette.faint)
                            .child(folder),
                    )
                    .child(div().flex_none().text_color(palette.dim).child(file.lines.len().to_string()))
                    .into_any_element()
            }
            Line::Found(at, nth) => {
                let (path, line) = (&found.files[at].path, &found.files[at].lines[nth]);
                // The space before the text says nothing here.
                let text = line.text.trim_start();
                let cut = line.text.len() - text.len();
                let style = HighlightStyle { background_color: Some(palette.selected), ..HighlightStyle::default() };
                let marks = line.matches.iter().filter_map(|(start, end)| {
                    let (start, end) = ((*start as usize).max(cut) - cut, (*end as usize).max(cut) - cut);
                    let is_whole = text.is_char_boundary(start) && text.is_char_boundary(end);
                    (start < end && end <= text.len() && is_whole).then_some((start..end, style))
                });
                let text = StyledText::new(text.to_owned()).with_highlights(marks);
                let (path, goal) = (path.clone(), goal(line));
                row.id(SharedString::from(format!("found-{at}-{nth}")))
                    .pl(dp(26.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.hover))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(FinderSignal::Open { path: path.clone(), goal });
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(text))
                    .child(div().flex_none().text_color(palette.faint).child(line.number.to_string()))
                    .into_any_element()
            }
        }
    }
}

/// Everything in a folder, whose name may have letters that mean something in a pattern.
fn folder_pattern(folder: &str) -> String {
    if folder.is_empty() {
        return String::new();
    }
    let mut pattern = String::with_capacity(folder.len() + 3);
    for letter in folder.chars() {
        // A comma would begin another pattern, and nothing can hide that. Any letter fits there.
        match letter {
            ',' => pattern.push('?'),
            '*' | '?' | '[' | ']' | '{' | '}' | '\\' | '!' => pattern.extend(['\\', letter]),
            _ => pattern.push(letter),
        }
    }
    pattern + "/**"
}

impl Render for Finder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let field = |input: &Entity<InputState>| {
            let field =
                div().flex_1().min_w_0().border_1().rounded(theme::ROUND).border_color(palette.line).bg(palette.ground);
            field.child(Input::new(input).appearance(false).bordered(false))
        };
        let options = div()
            .flex()
            .gap(dp(4.0))
            .child(self.option(MATCH_CASE, "Aa", t!("Match case"), cx))
            .child(self.option(WHOLE_WORD, "ab|", t!("Whole words"), cx))
            .child(self.option(REGEX, ".*", t!("Regular expression"), cx));
        let form = div().flex_none().flex().flex_col().gap(dp(6.0)).p(dp(10.0));
        let form = form.border_b_1().border_color(palette.line).child(field(&self.text)).child(options);
        let form = form.child(field(&self.include)).child(field(&self.exclude));
        let quiet = |text: String| div().flex_1().p(dp(12.0)).text_color(palette.dim).child(text).into_any_element();
        let mut remark = None;
        let content = match &self.state {
            State::Nothing => quiet(String::new()),
            State::Searching => quiet(t!("Searching\u{2026}").to_owned()),
            State::Failed(why) => quiet(why.clone()),
            State::Found(found) => {
                let count: usize =
                    found.files.iter().flat_map(|file| &file.lines).map(|line| line.matches.len().max(1)).sum();
                let files = found.files.len();
                let text = match (count, found.cut) {
                    (_, Some(Cut::TooLong)) => t!("The search took too long. There may be more.").to_owned(),
                    (0, _) => t!("Nothing found").to_owned(),
                    (_, Some(_)) => t!("The first {count} matches, in {files} files", count = count, files = files),
                    _ => t!(
                        "{matches} in {files}",
                        matches = tn!(count, "{count} match", "{count} matches"),
                        files = tn!(files, "{count} file", "{count} files")
                    ),
                };
                remark = Some(
                    div()
                        .flex_none()
                        .px(dp(12.0))
                        .py(dp(5.0))
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .child(text),
                );
                let (found, lines, finder) = (found.clone(), self.lines(found), cx.entity());
                let list = uniform_list("found", lines.len(), move |range, _, cx| {
                    finder.update(cx, |finder, cx| {
                        lines[range].iter().map(|line| finder.line(&found, *line, cx)).collect::<Vec<_>>()
                    })
                });
                div().flex_1().min_h_0().child(list.size_full()).into_any_element()
            }
        };
        div().size_full().flex().flex_col().child(form).children(remark).child(content)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::root("", "")]
    #[case::folder("src/web", "src/web/**")]
    #[case::route("app/[id]", "app/\\[id\\]/**")]
    #[case::comma("a,b", "a?b/**")]
    fn given_folder_when_searching_in_it_then_its_name_means_only_itself(#[case] folder: &str, #[case] expected: &str) {
        // Given
        let folder = folder.to_owned();

        // When
        let pattern = folder_pattern(&folder);

        // Then
        assert_eq!(pattern, expected);
    }
}
