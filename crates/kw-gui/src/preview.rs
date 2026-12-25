//! A Markdown file as readers see it.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyImageCache, App, ClipboardItem, Div, ElementId, Entity, FontWeight, HighlightStyle, ImageCache,
    ImageCacheError, ImageCacheItem, ImageCacheProvider, KeyDownEvent, ListOffset, Overflow, Pixels, RenderImage,
    Resource, SharedString, StyleRefinement, Window, canvas, div, image_cache,
};
use gpui_component::text::{FrontmatterPlugin, MarkdownExtensions, TextView, TextViewState, TextViewStyle};
use gpui_component::tooltip::Tooltip;
use kw_core::markdown::{FileLink, Link, Places, link};
use kw_core::path::one_line;

use crate::assets::COPY;
use crate::theme::{Palette, dp};
use crate::tool::tool;

const TEXT: f32 = 14.0;
/// Longer lines are hard to read.
const WIDEST: f32 = 820.0;
const MARGIN: f32 = 28.0;
/// How far an arrow key goes.
const STEP: f32 = 40.0;
/// Letters of an address that are shown before it is followed.
const LONGEST_SHOWN: usize = 200;
const LARGEST_PICTURE: u64 = 20 * 1024 * 1024;

/// The pictures of one view. They are read again when somebody comes back to it, and none is kept while nobody looks.
struct Pictures {
    folder: PathBuf,
    root: PathBuf,
    items: HashMap<PathBuf, Option<ImageCacheItem>>,
}

impl Pictures {
    fn new(folder: PathBuf, root: PathBuf, cx: &mut App) -> Entity<Self> {
        let pictures = cx.new(|_| Self { folder, root, items: HashMap::new() });
        cx.observe_release(&pictures, |pictures, cx| {
            for item in pictures.items.drain().filter_map(|(_, item)| item) {
                if let Some(Ok(image)) = item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        pictures
    }
}

/// The file with a picture. None for those in the web: whoever wrote the text would learn from the request that and when
/// somebody reads it, and an agent could put what it has read into the address.
fn picture(address: &str, folder: &Path, root: &Path) -> Option<PathBuf> {
    match link(address, folder)? {
        Link::File(FileLink { path, .. }) if path.starts_with(root) => Some(path),
        _ => None,
    }
}

/// Where a picture really is. None when a link leads out of the workspace, or to something that never ends.
fn real(path: &Path, root: &Path) -> Option<PathBuf> {
    // What cannot be read is not shown.
    let path = path.canonicalize().ok()?;
    let about = path.metadata().ok()?;
    let is_inside = path.starts_with(root.canonicalize().ok()?);
    (is_inside && about.is_file() && about.len() <= LARGEST_PICTURE).then_some(path)
}

impl ImageCache for Pictures {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let path = match resource {
            Resource::Uri(address) => picture(address.as_ref(), &self.folder, &self.root),
            Resource::Path(_) | Resource::Embedded(_) => None,
        };
        let item = path.and_then(|path| {
            let load = |path: &PathBuf| Some(ImageCacheItem::new(&Resource::Path(real(path, &self.root)?.into()), cx));
            self.items.entry(path).or_insert_with_key(load).as_mut()
        });
        // The text that stands for the picture is shown instead.
        let missing = || Some(Err(ImageCacheError::Asset("only pictures of the workspace are shown".into())));
        item.map_or_else(missing, |item| item.use_image(window))
    }
}

struct ShownPictures {
    folder: PathBuf,
    root: PathBuf,
}

impl ImageCacheProvider for ShownPictures {
    /// The state of an element ends with the first frame without it.
    fn provide(&mut self, window: &mut Window, cx: &mut App) -> AnyImageCache {
        let id: ElementId = SharedString::from(self.folder.to_string_lossy().into_owned()).into();
        window
            .with_global_id(id, |id, window| {
                window.with_element_state::<Entity<Pictures>, _>(id, |pictures, _| {
                    let pictures =
                        pictures.unwrap_or_else(|| Pictures::new(self.folder.clone(), self.root.clone(), cx));
                    (pictures.clone(), pictures)
                })
            })
            .into()
    }
}

/// Quotes that begin with `[!NOTE]` and the like, as on GitHub.
const CALLOUTS: [(&str, &str); 5] =
    [("note", "Note"), ("tip", "Tip"), ("important", "Important"), ("warning", "Warning"), ("caution", "Caution")];

fn callout(title: &'static str, cx: &App) -> Div {
    let palette = Palette::get(cx);
    let color = if matches!(title, "Warning" | "Caution") { palette.danger } else { palette.dim };
    let heading = div().text_color(color).font_weight(FontWeight::SEMIBOLD).child(title);
    div().pl(dp(14.0)).py(dp(6.0)).mb(dp(10.0)).border_l_2().border_color(color).child(heading)
}

fn extensions() -> MarkdownExtensions {
    let extensions = MarkdownExtensions::default().frontmatter().plugin(FrontmatterPlugin::new());
    CALLOUTS
        .into_iter()
        .fold(extensions, |extensions, (name, title)| extensions.block_surface(name, move |_, cx| callout(title, cx)))
}

/// Where to go as soon as the text is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goal {
    /// This place in the source stands on top.
    Top(usize),
    /// This place can be seen somewhere.
    Seen(usize),
}

/// A text that can be shown, with its places.
pub struct Checked {
    text: String,
    places: Places,
}

/// Reads a text on a thread of its own. Neither the threads for other work nor that of the window have a stack for
/// what the parser makes of a hostile file.
pub async fn check(text: String) -> Result<Checked, SharedString> {
    let (done, checked) = async_channel::bounded(1);
    let work = move || {
        let places = kw_core::markdown::read(&text);
        // Whoever has asked may be gone by now.
        let _ = done.send_blocking(places.map(|places| Checked { text, places }));
    };
    let thread = std::thread::Builder::new().name("markdown".into()).stack_size(kw_core::markdown::STACK);
    let failed = || SharedString::from("The file could not be read");
    thread.spawn(work).map_err(|_| failed())?;
    checked.recv().await.map_err(|_| failed())?.map_err(|obstacle| obstacle.to_string().into())
}

pub struct Preview {
    state: Entity<TextViewState>,
    places: Places,
    extensions: MarkdownExtensions,
    goal: Option<Goal>,
    /// Where the reader was before the text changed. A new number of blocks begins at the top otherwise.
    kept: Rc<Cell<Option<ListOffset>>>,
    /// Of the last frame.
    width: Rc<Cell<Pixels>>,
}

impl Preview {
    pub fn new(checked: Checked, cx: &mut App) -> Self {
        Self {
            state: cx.new(|cx| TextViewState::markdown(&checked.text, cx)),
            places: checked.places,
            extensions: extensions(),
            goal: None,
            kept: Rc::default(),
            width: Rc::default(),
        }
    }

    pub fn show(&mut self, checked: Checked, cx: &mut App) {
        self.places = checked.places;
        self.state.update(cx, |state, cx| {
            if self.kept.get().is_none() {
                self.kept.set(Some(state.list_state().logical_scroll_top()));
            }
            state.set_text(&checked.text, cx);
        });
    }

    /// Goes to a place by its name. False when there is none.
    pub fn go(&mut self, name: &str) -> bool {
        let at = self.places.find(name);
        self.goal = at.map(Goal::Top).or(self.goal);
        at.is_some()
    }

    /// Follows whoever writes beside it.
    pub fn follow(&mut self, at: usize) {
        self.goal = Some(Goal::Seen(at));
    }

    /// The whole text, as it is shown.
    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).rendered_text().as_str().to_owned()
    }

    pub fn scroll_top(&self, cx: &App) -> ListOffset {
        self.state.read(cx).list_state().logical_scroll_top()
    }

    fn reach_goal(&mut self, window: &Window, cx: &mut App) {
        let state = self.state.read(cx);
        let Some(goal) = self.goal else { return };
        if state.is_parsing() || state.list_state().item_count() == 0 {
            return window.request_animation_frame();
        }
        self.goal = None;
        self.kept.set(None);
        let list = state.list_state().clone();
        let (Goal::Top(at) | Goal::Seen(at)) = goal;
        if goal == Goal::Top(0) {
            return list.scroll_to(ListOffset::default());
        }
        // Something at the place may not be shown, such as the name of an anchor. What comes after it is.
        let text = state.rendered_text();
        let Some(found) = text.range_for_source(at..text.source().len()) else { return };
        if matches!(goal, Goal::Top(_)) {
            // From below, it comes up only as far as the upper edge.
            list.scroll_to_end();
        }
        self.state.update(cx, |state, cx| {
            // The place is one of this very text.
            let _ = state.reveal_range(found.start..found.start, cx);
        });
    }

    /// Moves with the keys that a reader expects. False when the key is another one.
    pub fn press(&self, event: &KeyDownEvent, window: &Window, cx: &mut App) -> bool {
        let key = &event.keystroke;
        if key.modifiers.modified() && !(key.modifiers.shift && key.key == "space") {
            return false;
        }
        let list = self.state.read(cx).list_state().clone();
        let step = dp(STEP).to_pixels(window.rem_size());
        let page = list.viewport_bounds().size.height * 0.9;
        match key.key.as_str() {
            "down" => list.scroll_by(step),
            "up" => list.scroll_by(-step),
            "space" if key.modifiers.shift => list.scroll_by(-page),
            "pagedown" | "space" => list.scroll_by(page),
            "pageup" => list.scroll_by(-page),
            "home" => list.scroll_to(ListOffset::default()),
            "end" => list.scroll_to_end(),
            _ => return false,
        }
        self.state.update(cx, |_, cx| cx.notify());
        true
    }

    /// `follow` gets the address of a link.
    pub fn draw(
        &mut self,
        folder: &Path,
        root: &Path,
        mono: SharedString,
        follow: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static,
        window: &Window,
        cx: &mut App,
    ) -> AnyElement {
        self.reach_goal(window, cx);
        let palette = Palette::get(cx);
        let scrolls = {
            let mut style = StyleRefinement::default().border_color(palette.line);
            style.overflow.x = Some(Overflow::Scroll);
            style
        };
        let code = StyleRefinement::default().bg(palette.panel).font_family(mono).text_size(dp(TEXT - 1.5));
        let style = TextViewStyle::default()
            .code_block(code)
            .inline_code(HighlightStyle { background_color: Some(palette.hover), ..HighlightStyle::default() })
            .table(scrolls)
            .table_head(StyleRefinement::default().bg(palette.panel).text_color(palette.text));
        let widest = dp(WIDEST).to_pixels(window.rem_size());
        let margin = ((self.width.get() - widest) / 2.0).max(dp(MARGIN).to_pixels(window.rem_size()));
        let view = TextView::new(&self.state)
            .style(style)
            .markdown_extensions(self.extensions.clone())
            .selectable(true)
            .scrollable(true)
            .code_block_actions(move |block, _, _| {
                let code = block.code();
                tool("copy-code", COPY, "Copy the code", palette)
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.to_string())))
            })
            .on_link_click(move |address, _, window, cx| follow(address, window, cx))
            .link_tooltip(|address, window, cx| Tooltip::new(shown(address)).build(window, cx))
            .px(margin)
            .pt(dp(10.0));
        let (kept, state, width) = (self.kept.clone(), self.state.clone(), self.width.clone());
        let before = canvas(
            move |bounds, window, cx| {
                if width.replace(bounds.size.width) != bounds.size.width {
                    // The margins are for another width.
                    window.request_animation_frame();
                }
                let state = state.read(cx);
                if !state.is_parsing()
                    && let Some(at) = kept.take()
                {
                    state.list_state().scroll_to(at);
                }
            },
            |_, (), _, _| {},
        );
        let pictures = ShownPictures { folder: folder.to_path_buf(), root: root.to_path_buf() };
        let content = div()
            .relative()
            .size_full()
            .text_size(dp(TEXT))
            .line_height(gpui::relative(1.6))
            .text_color(palette.text)
            // It comes first, so that the list finds the place before it is laid out.
            .child(before.absolute().inset_0())
            .child(view);
        image_cache(pictures).size_full().child(content).into_any_element()
    }
}

/// An address for the user, before they follow it.
fn shown(address: &str) -> String {
    let address = one_line(address);
    let cut = address.char_indices().nth(LONGEST_SHOWN);
    cut.map_or_else(|| address.clone(), |(at, _)| format!("{}\u{2026}", &address[..at]))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::beside_the_text("a%20b.png", Some("/repo/docs/a b.png"))]
    #[case::in_another_folder("../assets/logo.svg", Some("/repo/assets/logo.svg"))]
    #[case::outside("../../private.png", None)]
    #[case::whole_path_outside("/etc/logo.png", None)]
    #[case::web("https://example.com/pixel.png?secret", None)]
    #[case::other_scheme("ftp://example.com/a.png", None)]
    fn given_address_of_a_picture_when_loading_it_then_only_files_of_the_workspace_are_read(
        #[case] address: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let (folder, root) = (Path::new("/repo/docs"), Path::new("/repo"));

        // When
        let picture = picture(address, folder, root);

        // Then
        assert_eq!(picture, expected.map(PathBuf::from));
    }

    #[rstest]
    #[case::file("a.png", true)]
    #[case::link_to_a_file_inside("inside.png", true)]
    #[case::link_to_a_file_outside("outside.png", false)]
    #[case::link_to_something_without_an_end("endless.png", false)]
    #[case::folder("docs", false)]
    #[case::huge("huge.png", false)]
    #[case::missing("missing.png", false)]
    fn given_path_of_a_picture_when_looking_where_it_is_then_only_a_file_of_the_workspace_is_read(
        #[case] name: &str,
        #[case] expected: bool,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("a.png"), "a").unwrap();
        std::fs::write(dir.path().join("secret.png"), "a").unwrap();
        std::fs::File::create(root.join("huge.png")).unwrap().set_len(20 * 1024 * 1024 + 1).unwrap();
        std::os::unix::fs::symlink("a.png", root.join("inside.png")).unwrap();
        std::os::unix::fs::symlink("../secret.png", root.join("outside.png")).unwrap();
        std::os::unix::fs::symlink("/dev/zero", root.join("endless.png")).unwrap();

        // When
        let found = real(&root.join(name), &root);

        // Then
        assert_eq!(found.is_some(), expected);
    }
}
