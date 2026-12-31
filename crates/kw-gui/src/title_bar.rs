//! The bar above everything: where the user is, and on the right what is made here, what is shown in a tab, and the panel.
//! Each of the three has its own form, because they do different things.

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, Anchor, App, Context, Div, FontWeight, InteractiveElement, Interactivity, IntoElement, ParentElement,
    Pixels, RenderOnce, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, TextRun, Window,
    WindowControlArea, div, px,
};
use gpui_component::Selectable;
use gpui_component::menu::{DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use kw_core::layout::{Content, Edge, Layout};

use crate::assets::{self, CREW, MERGES, OVERLAY, PANEL, PLUS, SIDEBAR, arrow, icon};
use crate::settings::Part;
use crate::shell::{
    BAR, BUTTONS, NewTerminal, NewWorktree, OpenPalette, Shell, ShowAgents, ShowAllWorktrees, ShowKeys, ShowMerges,
    ShowSettings, SplitDown, SplitRight, StartAgent, TogglePanel, ToggleSidebar, gives_way,
};
use crate::theme::{self, Palette, dp};
use crate::tour::Stop;

const HIGH: f32 = 24.0;
/// Of each view, so that they stay in place whichever is shown and look the same across fonts. All get more when one of
/// them has a longer name.
const WIDE: f32 = 112.0;
/// In a narrower window they have only their signs, so that the name of the worktree can still be read. With the three
/// current labels and the usual text size the names give way below 974 points, keeping 638 points beside them; a longer
/// label adds its width.
const ROOM: f32 = 974.0;
/// What a view has beside its name: its sign, and the ground around both.
const AROUND: f32 = 24.0;

/// How wide all views are and which window has room for them, for the names they have in this language.
fn widths(names: [&'static str; 3], window: &Window, cx: &App) -> (Pixels, Pixels) {
    let size = theme::BODY.to_pixels(window.rem_size());
    let run = |text: &str| TextRun {
        len: text.len(),
        font: gpui::font(theme::UI_FONT),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let wide = |name: &'static str| window.text_system().shape_line(name.into(), size, &[run(name)], None).width();
    let usual = theme::pixels(WIDE, cx);
    let each = names.into_iter().map(wide).fold(px(0.0), Pixels::max) + theme::pixels(AROUND, cx);
    let each = each.max(usual);
    (each, theme::pixels(ROOM, cx) + (each - usual) * names.len() as f32)
}

/// The hint has the key of the action, too, when there is one.
fn hinted(id: &'static str, about: &'static str, action: Option<Box<dyn Action>>) -> Stateful<Div> {
    let button = div().id(id).flex().flex_none().items_center().justify_center().gap(dp(5.0)).cursor_pointer();
    button.tooltip(move |window, cx| {
        let hint = Tooltip::new(about);
        let hint = match &action {
            Some(action) => hint.action(action.as_ref(), None),
            None => hint,
        };
        hint.build(window, cx)
    })
}

/// Opens the menu with everything else that can be made.
#[derive(IntoElement)]
struct More {
    base: Stateful<Div>,
    is_open: bool,
}

impl Styled for More {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for More {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl Selectable for More {
    fn selected(mut self, is_open: bool) -> Self {
        self.is_open = is_open;
        self
    }

    fn is_selected(&self) -> bool {
        self.is_open
    }
}

impl DropdownMenu for More {}

impl RenderOnce for More {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = Palette::get(cx);
        self.base.when(self.is_open, |base| base.bg(palette.selected)).child(arrow(true, dp(12.0), palette.dim))
    }
}

impl Shell {
    pub(crate) fn title_bar(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let place = store.selected().map(|workspace| {
            let project = store.state.projects.iter().find(|p| p.id == workspace.project).map(|p| p.name.clone());
            let branch = workspace.branch.clone().unwrap_or_default();
            (
                project.unwrap_or_default(),
                workspace.name.clone(),
                branch,
                workspace.path.as_path().display().to_string(),
            )
        });
        let has_panel = store.ui.side.is_some() && store.selected().is_some();
        let panel = |id, about, action, sign, is_shown| {
            let color = if is_shown { palette.text } else { palette.dim };
            let button = hinted(id, about, action).h(dp(HIGH)).px(dp(8.0)).rounded(theme::ROUND);
            button.hover(|style| style.bg(palette.hover)).child(icon(sign, dp(15.0), color))
        };
        let sidebar = panel("toggle-sidebar", t!("Sidebar"), Some(Box::new(ToggleSidebar)), SIDEBAR, self.has_sidebar);
        let badge = self.news_badge(window, cx);
        let sidebar = match badge {
            Some(count) => sidebar.relative().child(
                div()
                    .absolute()
                    .top(px(0.0))
                    .right(px(0.0))
                    .px(px(3.0))
                    .rounded(theme::ROUND)
                    .bg(palette.selected)
                    .text_color(palette.text)
                    .text_size(px(9.0))
                    .child(count.to_string()),
            ),
            None => sidebar,
        };
        let side =
            panel("toggle-panel", t!("Files, search, and changes"), Some(Box::new(TogglePanel)), PANEL, has_panel);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(6.0))
            .h(dp(BAR))
            .when(cfg!(target_os = "macos"), |bar| bar.pl(px(BUTTONS)))
            .when(!cfg!(target_os = "macos"), |bar| bar.pl(dp(BUTTONS)))
            .pr(dp(8.0))
            .window_control_area(WindowControlArea::Drag)
            .child(sidebar.on_click(cx.listener(|shell, _, window, cx| shell.toggle_sidebar(window, cx))))
            .when_some(place, |bar, (project, workspace, branch, path)| {
                let name = div().min_w_0().truncate().text_ellipsis_middle();
                let own = div().min_w_0().truncate().text_ellipsis_middle();
                bar.child(own.text_color(palette.dim).child(project))
                    .child(div().flex_none().text_color(palette.faint).child("/"))
                    .child(name.font_weight(FontWeight::SEMIBOLD).child(workspace.clone()))
                    .when(branch != workspace, |bar| {
                        let name = div().min_w_0().truncate().text_ellipsis_middle();
                        bar.child(name.text_color(palette.dim).child(branch))
                    })
                    .child(gives_way(div().truncate().text_size(theme::SMALL).text_color(palette.faint).child(path)))
            })
            .child(div().flex_1())
            .child(self.maker(cx))
            .child(self.views(window, cx))
            .child(
                side.relative()
                    .child(self.spots.mark(Stop::Panel))
                    .on_click(cx.listener(|shell, _, window, cx| shell.flip_panel(window, cx))),
            )
    }

    /// One click starts an agent, which is what one makes most. Everything else is in the menu beside it.
    fn maker(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let half = |id, about, action| hinted(id, about, action).h_full().hover(|style| style.bg(palette.hover));
        let agent = half("start-agent", t!("Start an agent here"), Some(Box::new(StartAgent))).px(dp(8.0));
        let agent = agent.child(icon(PLUS, dp(12.0), palette.dim)).child(t!("Agent"));
        let agent = agent.relative().child(self.spots.mark(Stop::Agent));
        let more = half("make-more", t!("More to make, and all commands"), None).w(dp(22.0));
        let more = more.relative().child(self.spots.mark(Stop::More));
        let shell = cx.weak_entity();
        let menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let make = |label,
                        sign: &'static str,
                        action: Box<dyn Action>,
                        does: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                let item: PopupMenuItem = Self::does(&shell, label, does);
                item.icon(gpui_component::Icon::empty().path(sign)).action(action)
            };
            menu.item(make(t!("New terminal"), PLUS, Box::new(NewTerminal), |shell, window, cx| {
                shell.new_terminal(None, window, cx);
            }))
            .item(make(t!("Split right"), assets::SPLIT_RIGHT, Box::new(SplitRight), |shell, window, cx| {
                shell.new_terminal(Some(Edge::Right), window, cx);
            }))
            .item(make(t!("Split down"), assets::SPLIT_DOWN, Box::new(SplitDown), |shell, window, cx| {
                shell.new_terminal(Some(Edge::Down), window, cx);
            }))
            .separator()
            .item(make(t!("New worktree\u{2026}"), assets::FOLDER, Box::new(NewWorktree), |shell, window, cx| {
                shell.new_worktree(None, window, cx);
            }))
            // On Linux there is no menu bar, and the user may have taken the keys away.
            .separator()
            .item(make(t!("Go to anything\u{2026}"), assets::SEARCH, Box::new(OpenPalette), |shell, window, cx| {
                shell.open_palette(window, cx);
            }))
            .item(make(t!("Settings\u{2026}"), assets::SLIDERS, Box::new(ShowSettings), |shell, window, cx| {
                shell.show_settings(None, window, cx);
            }))
            .item(make(
                t!("Keyboard shortcuts\u{2026}"),
                assets::KEYS,
                Box::new(ShowKeys),
                |shell, window, cx| {
                    shell.show_settings(Some(Part::Shortcuts), window, cx);
                },
            ))
        };
        div()
            .flex()
            .flex_none()
            .h(dp(HIGH))
            .rounded(theme::ROUND)
            .overflow_hidden()
            .bg(palette.panel)
            .child(agent.on_click(cx.listener(|shell, _, window, cx| shell.ask_agent(Vec::new(), window, cx))))
            .child(div().flex_none().w(px(1.0)).h_full().bg(palette.line))
            .child(More { base: more, is_open: false }.dropdown_menu_with_anchor(Anchor::TopRight, menu))
    }

    /// What is shown in a tab of its own. None of them is chosen while a terminal or a file is in front.
    fn views(&self, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let names = [t!("Agents"), t!("All changes"), t!("Merges")];
        let (each, room) = widths(names, window, cx);
        let has_names = window.viewport_size().width >= room;
        let store = self.store.read(cx);
        let front = store.layout().and_then(Layout::current).map(|tab| &tab.content);
        let shows_agents = matches!(front, Some(Content::Agents));
        let shows_merges = matches!(front, Some(Content::Merges));
        let shows_all = matches!(front, Some(Content::Overlay));
        // Whether it is shown now must be seen without a click.
        let view = |id, label: &'static str, about, action, sign, is_shown: bool| {
            let color = if is_shown { palette.text } else { palette.dim };
            let view = hinted(id, about, action)
                .h_full()
                .w(if has_names { each } else { theme::pixels(30.0, cx) })
                .rounded(dp(4.0))
                .text_color(color);
            view.when(is_shown, |view| view.bg(palette.selected))
                .when(!is_shown, |view| view.hover(|style| style.text_color(palette.text).bg(palette.hover)))
                .child(icon(sign, dp(13.0), color))
                .children(has_names.then_some(label))
        };
        let about = t!("All agents of the project, in a tab");
        let agents = view("agents", names[0], about, Some(Box::new(ShowAgents)), CREW, shows_agents);
        let about = t!("What all worktrees have changed, laid over each other, in a tab");
        let all = view("all-changes", names[1], about, Some(Box::new(ShowAllWorktrees)), OVERLAY, shows_all);
        let about = t!("The worktrees in the order to merge them, with their conflicts, in a tab");
        let merges = view("merges", names[2], about, Some(Box::new(ShowMerges)), MERGES, shows_merges);
        div()
            .flex()
            .flex_none()
            .h(dp(HIGH))
            .p(px(1.0))
            .gap(px(1.0))
            .border_1()
            .border_color(palette.line)
            .rounded(theme::ROUND)
            .relative()
            .child(self.spots.mark(Stop::Views))
            .child(agents.on_click(cx.listener(|shell, _, window, cx| shell.open_tab(Content::Agents, window, cx))))
            .child(all.on_click(cx.listener(|shell, _, window, cx| shell.open_tab(Content::Overlay, window, cx))))
            .child(merges.on_click(cx.listener(|shell, _, window, cx| shell.open_tab(Content::Merges, window, cx))))
    }
}
