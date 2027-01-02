//! Tabs of a workspace, and how they share the window.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::files::moved;
use crate::id::SessionId;
use crate::path::FileName;
use crate::source_control::Scope;
use crate::story::Member;

/// Shares of a split add up to roughly this. Integers, so that a layout is the same after it was stored.
const WHOLE: u32 = 1000;
/// Smallest share a part keeps while its border is dragged.
const LEAST: u32 = 80;
/// More than that in a stored layout is a mistake.
const MOST_TABS: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    Terminal(SessionId),
    /// Who works for whom in this project.
    Agents,
    /// In which order the worktrees of this project are merged best.
    Merges,
    /// What all worktrees of this project have changed, laid over each other.
    Overlay,
    /// Changed files, before and after.
    Review(Scope),
    /// A file to read and write.
    File(FileName),
    /// What a subagent does.
    Subagent(Member),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GroupId(u32);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    pub content: Content,
    /// Only to have a look. The next file that is looked at takes its place.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_preview: bool,
}

/// Where a tab is, to put it back later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    /// Its group, and then the others, the nearest first.
    groups: Vec<GroupId>,
    at: usize,
}

/// Tabs of which one is visible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub tabs: Vec<Tab>,
    /// Position of the visible tab.
    pub active: usize,
}

impl Group {
    pub fn visible(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    /// Parts are next to each other.
    Row,
    /// Parts are above each other.
    Column,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub share: u32,
    pub node: Node,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Node {
    Group(Group),
    Split { axis: Axis, parts: Vec<Part> },
}

/// A border between two parts of a split, as somebody has seen it. The layout may change before it is moved, so it knows
/// what is on its sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Border {
    path: Vec<usize>,
    at: usize,
    sides: [Vec<GroupId>; 2],
    /// The shares of both sides, and of all parts. A side that was smaller than usual at first may stay so.
    shares: [u32; 2],
    whole: u32,
}

impl Border {
    /// The one after part `at` of the split with these parts, that `path` leads to.
    pub fn new(path: &[usize], parts: &[Part], at: usize) -> Option<Self> {
        let whole = parts.iter().map(|part| part.share).sum::<u32>().max(1);
        let sides = sides(parts, at)?;
        Some(Self { path: path.to_vec(), at, sides, shares: [parts[at].share, parts[at + 1].share], whole })
    }

    pub fn is_in(&self, path: &[usize]) -> bool {
        self.path == path
    }
}

/// The groups before and after the border.
fn sides(parts: &[Part], at: usize) -> Option<[Vec<GroupId>; 2]> {
    let [before, after] = parts.get(at..at + 2)? else { return None };
    Some([before, after].map(|part| {
        let mut groups = Vec::new();
        part.node.groups(&mut groups);
        groups.iter().map(|group| group.id).collect()
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Up,
    Down,
}

impl Edge {
    fn axis(self) -> Axis {
        if matches!(self, Self::Left | Self::Right) { Axis::Row } else { Axis::Column }
    }

    fn is_before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
}

impl Step {
    fn from(self, at: usize, count: usize) -> usize {
        match self {
            Self::Next => (at + 1) % count,
            Self::Previous => (at + count - 1) % count,
        }
    }
}

/// There is always at least one group, and only the last one may be empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub root: Node,
    pub focus: GroupId,
    next: u32,
}

impl Default for Layout {
    fn default() -> Self {
        let id = GroupId(0);
        Self { root: Node::Group(Group { id, tabs: Vec::new(), active: 0 }), focus: id, next: 1 }
    }
}

impl Node {
    fn groups<'a>(&'a self, into: &mut Vec<&'a Group>) {
        match self {
            Self::Group(group) => into.push(group),
            Self::Split { parts, .. } => parts.iter().for_each(|part| part.node.groups(into)),
        }
    }

    fn find(&mut self, wanted: &dyn Fn(&Group) -> bool) -> Option<&mut Group> {
        match self {
            Self::Group(group) => wanted(group).then_some(group),
            Self::Split { parts, .. } => parts.iter_mut().find_map(|part| part.node.find(wanted)),
        }
    }

    /// Puts `new` next to the group with this id.
    fn insert_beside(&mut self, beside: GroupId, edge: Edge, new: &mut Option<Group>) {
        match self {
            Self::Group(group) if group.id == beside => {
                let Some(new) = new.take() else { return };
                let old = Self::Group(group.clone());
                let half = |node| Part { share: WHOLE / 2, node };
                let mut parts = vec![half(old), half(Self::Group(new))];
                if edge.is_before() {
                    parts.reverse();
                }
                *self = Self::Split { axis: edge.axis(), parts };
            }
            Self::Group(_) => {}
            Self::Split { axis, parts } => {
                let is_it = |part: &Part| matches!(&part.node, Self::Group(group) if group.id == beside);
                // Another part of the same row instead of a row within the row, so all of them can be made equal.
                if let Some(at) = parts.iter().position(is_it).filter(|_| *axis == edge.axis())
                    && let Some(new) = new.take()
                {
                    let half = (parts[at].share / 2).max(1);
                    parts[at].share = half;
                    let place = if edge.is_before() { at } else { at + 1 };
                    parts.insert(place, Part { share: half, node: Self::Group(new) });
                    return;
                }
                parts.iter_mut().for_each(|part| part.node.insert_beside(beside, edge, new));
            }
        }
    }

    /// The parts of the split that `path` leads to.
    fn split(&self, path: &[usize]) -> Option<&[Part]> {
        let Self::Split { parts, .. } = self else { return None };
        match path {
            [] => Some(parts),
            [step, rest @ ..] => parts.get(*step)?.node.split(rest),
        }
    }

    fn split_mut(&mut self, path: &[usize]) -> Option<&mut [Part]> {
        let Self::Split { parts, .. } = self else { return None };
        match path {
            [] => Some(parts),
            [step, rest @ ..] => parts.get_mut(*step)?.node.split_mut(rest),
        }
    }

    fn each_group(&mut self, change: &mut dyn FnMut(&mut Group)) {
        match self {
            Self::Group(group) => change(group),
            Self::Split { parts, .. } => parts.iter_mut().for_each(|part| part.node.each_group(change)),
        }
    }

    fn each_part(&mut self, change: &mut dyn FnMut(&mut Part)) {
        if let Self::Split { parts, .. } = self {
            for part in parts {
                change(part);
                part.node.each_part(change);
            }
        }
    }

    /// Drops empty groups, and splits with one part.
    fn tidy(self) -> Option<Self> {
        let Self::Split { axis, parts } = self else {
            return Some(self).filter(|node| !matches!(node, Self::Group(group) if group.tabs.is_empty()));
        };
        let mut left = Vec::with_capacity(parts.len());
        for part in parts {
            match part.node.tidy() {
                Some(Self::Split { axis: inner, parts }) if inner == axis => {
                    let whole = parts.iter().map(|part| part.share).sum::<u32>().max(1);
                    left.extend(parts.into_iter().map(|p| Part { share: (p.share * part.share / whole).max(1), ..p }));
                }
                Some(node) => left.push(Part { share: part.share, node }),
                None => {}
            }
        }
        match left.len() {
            0 | 1 => left.pop().map(|part| part.node),
            _ => Some(Self::Split { axis, parts: left }),
        }
    }
}

impl Layout {
    pub fn groups(&self) -> Vec<&Group> {
        let mut groups = Vec::new();
        self.root.groups(&mut groups);
        groups
    }

    pub fn tabs(&self) -> impl Iterator<Item = &Tab> {
        self.groups().into_iter().flat_map(|group| &group.tabs)
    }

    pub fn focused(&self) -> Option<&Group> {
        self.groups().into_iter().find(|group| group.id == self.focus)
    }

    /// The tab that gets what the user types.
    pub fn current(&self) -> Option<&Tab> {
        self.focused().and_then(Group::visible)
    }

    pub fn find(&self, content: &Content) -> Option<TabId> {
        self.tabs().find(|tab| tab.content == *content).map(|tab| tab.id)
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    fn group(&mut self, id: GroupId) -> Option<&mut Group> {
        self.root.find(&|group| group.id == id)
    }

    fn group_of(&mut self, tab: TabId) -> Option<&mut Group> {
        self.root.find(&|group| group.tabs.iter().any(|own| own.id == tab))
    }

    fn add(&mut self, content: Content, shown: bool) -> TabId {
        let id = TabId(self.id());
        let focus = self.focus;
        if let Some(group) = self.group(focus) {
            let place = if shown { group.active + 1 } else { group.tabs.len() }.min(group.tabs.len());
            group.tabs.insert(place, Tab { id, content, is_preview: false });
            if shown {
                group.active = place;
            }
        }
        id
    }

    /// Shows this in the tab that has it already, or in a new one.
    pub fn open(&mut self, content: Content) -> TabId {
        match self.find(&content) {
            Some(tab) => {
                self.show(tab);
                tab
            }
            None => self.add(content, true),
        }
    }

    /// Shows this only to have a look, in the place of what was looked at before.
    pub fn peek(&mut self, content: Content) -> TabId {
        if let Some(tab) = self.find(&content) {
            self.show(tab);
            return tab;
        }
        let looked_at = self.focused().and_then(|group| group.tabs.iter().find(|tab| tab.is_preview)).map(|tab| tab.id);
        if let Some(tab) = looked_at {
            self.show(tab);
        }
        let new = self.add(content, true);
        if let Some(tab) = looked_at {
            self.close(tab);
        }
        self.each_tab(&mut |tab| tab.is_preview |= tab.id == new);
        new
    }

    /// The user wants to keep what they only looked at.
    pub fn pin(&mut self, tab: TabId) {
        self.each_tab(&mut |own| own.is_preview &= own.id != tab);
    }

    /// Files that were moved are shown where they are now.
    pub fn follow_move(&mut self, from: &Path, to: &Path) {
        let is_in_the_way =
            |tab: &&Tab| matches!(&tab.content, Content::File(file) if moved(&file.0, to, to).is_some());
        // Nothing was there, so these files are gone.
        let gone: Vec<_> = self.tabs().filter(is_in_the_way).map(|tab| tab.id).collect();
        gone.into_iter().for_each(|tab| self.close(tab));
        self.each_tab(&mut |tab| {
            if let Content::File(file) = &mut tab.content
                && let Some(path) = moved(&file.0, from, to)
            {
                file.0 = path;
            }
        });
    }

    fn each_tab(&mut self, change: &mut dyn FnMut(&mut Tab)) {
        self.root.each_group(&mut |group| group.tabs.iter_mut().for_each(&mut *change));
    }

    pub fn show(&mut self, tab: TabId) {
        let Some(group) = self.group_of(tab) else { return };
        group.active = group.tabs.iter().position(|own| own.id == tab).unwrap_or_default();
        self.focus = group.id;
    }

    pub fn focus(&mut self, group: GroupId) {
        if self.group(group).is_some() {
            self.focus = group;
        }
    }

    /// Opens this beside the focused group.
    pub fn split(&mut self, edge: Edge, content: Content) -> TabId {
        let tab = Tab { id: TabId(self.id()), content, is_preview: false };
        let id = tab.id;
        self.place(tab, self.focus, edge);
        id
    }

    fn place(&mut self, tab: Tab, beside: GroupId, edge: Edge) {
        let group = Group { id: GroupId(self.id()), tabs: vec![tab], active: 0 };
        self.focus = group.id;
        self.root.insert_beside(beside, edge, &mut Some(group));
        self.tidy();
    }

    fn take(&mut self, tab: TabId) -> Option<Tab> {
        let group = self.group_of(tab)?;
        let at = group.tabs.iter().position(|own| own.id == tab)?;
        let taken = group.tabs.remove(at);
        // The next one takes its place; the last one gives way to the one before it.
        if at < group.active || group.active == group.tabs.len() {
            group.active = group.active.saturating_sub(1);
        }
        Some(taken)
    }

    pub fn spot(&self, tab: TabId) -> Option<Spot> {
        let groups = self.groups();
        let own = groups.iter().position(|group| group.tabs.iter().any(|own| own.id == tab))?;
        let at = groups[own].tabs.iter().position(|own| own.id == tab)?;
        let mut near: Vec<_> =
            groups.iter().enumerate().map(|(place, group)| (place.abs_diff(own), group.id)).collect();
        // Of two that are as near, the one before it, which has got its room.
        near.sort_by_key(|(far, _)| *far);
        Some(Spot { groups: near.into_iter().map(|(_, id)| id).collect(), at })
    }

    /// Shows this where it was, or in the nearest group that is left.
    pub fn put_back(&mut self, content: Content, spot: &Spot) {
        let tab = self.open(content);
        let left = spot.groups.iter().find(|id| self.groups().iter().any(|group| group.id == **id)).copied();
        if let Some(group) = left {
            let is_own = spot.groups.first() == Some(&group);
            let place = if is_own { spot.at } else { usize::MAX };
            self.move_to(tab, group, place);
        }
    }

    pub fn close(&mut self, tab: TabId) {
        self.take(tab);
        self.tidy();
    }

    /// Moves a tab to a place in a group, which can be its own.
    pub fn move_to(&mut self, tab: TabId, group: GroupId, place: usize) {
        if self.group(group).is_none() {
            return;
        }
        let Some(tab) = self.take(tab) else { return };
        if let Some(group) = self.group(group) {
            group.active = place.min(group.tabs.len());
            group.tabs.insert(group.active, tab);
        }
        self.focus = group;
        self.tidy();
    }

    /// Moves a tab into a new group beside another one.
    pub fn move_beside(&mut self, tab: TabId, group: GroupId, edge: Edge) {
        let is_alone = self.group(group).is_none_or(|own| own.tabs.len() == 1 && own.tabs[0].id == tab);
        if is_alone {
            return;
        }
        if let Some(tab) = self.take(tab) {
            self.place(tab, group, edge);
        }
    }

    pub fn step_tab(&mut self, step: Step) {
        let focus = self.focus;
        if let Some(group) = self.group(focus).filter(|group| !group.tabs.is_empty()) {
            group.active = step.from(group.active, group.tabs.len());
        }
    }

    /// The tab with this number, from 0. The last one when there are fewer, as in browsers with 9.
    pub fn show_nth(&mut self, nth: usize) {
        let focus = self.focus;
        if let Some(group) = self.group(focus) {
            group.active = nth.min(group.tabs.len().saturating_sub(1));
        }
    }

    pub fn step_group(&mut self, step: Step) {
        let groups: Vec<_> = self.groups().into_iter().map(|group| group.id).collect();
        let at = groups.iter().position(|id| *id == self.focus).unwrap_or_default();
        self.focus = groups[step.from(at, groups.len())];
    }

    /// Are the same groups still on its sides?
    pub fn has(&self, border: &Border) -> bool {
        self.root.split(&border.path).and_then(|parts| sides(parts, border.at)).as_ref() == Some(&border.sides)
    }

    /// Puts a border that is held at this place, in thousandths of its split. A place and not a distance, because the
    /// mouse tells several before the window has drawn the first. False when that border is gone.
    pub fn drag(&mut self, border: &Border, to_mille: i32) -> bool {
        if !self.has(border) {
            return false;
        }
        let Some(parts) = self.root.split_mut(&border.path) else { return false };
        // Splitting halves shares, so they can become too small to tell places apart.
        let finer = WHOLE / parts.iter().map(|part| part.share).sum::<u32>().clamp(1, WHOLE);
        parts.iter_mut().for_each(|part| part.share *= finer);
        let whole = parts.iter().map(|part| part.share).sum::<u32>();
        let start = parts.iter().take(border.at).map(|part| part.share).sum::<u32>();
        let Some([before, after]) = parts.get_mut(border.at..border.at + 2) else { return false };
        let both = before.share + after.share;
        let least = border.shares.map(|share| {
            let at_first = share * whole / border.whole;
            (LEAST * whole / WHOLE).min(at_first).max(1)
        });
        // Unless both have become smaller meanwhile.
        let least = if least[0] + least[1] > both { [both / 2; 2] } else { least };
        let place = (i64::from(to_mille) * i64::from(whole) + i64::from(WHOLE / 2)) / i64::from(WHOLE);
        let wanted = u32::try_from((place - i64::from(start)).max(0)).unwrap_or(u32::MAX);
        before.share = wanted.clamp(least[0], both - least[1]);
        after.share = both - before.share;
        true
    }

    /// Drops the tabs of terminals that are gone, and adds one for each that has none, without showing it: agents and the
    /// `kw` command start terminals too. True when something changed.
    pub fn follow(&mut self, terminals: &[SessionId]) -> bool {
        let known: HashSet<_> = terminals.iter().collect();
        let is_gone = |tab: &&Tab| matches!(&tab.content, Content::Terminal(id) if !known.contains(id));
        let gone: Vec<_> = self.tabs().filter(is_gone).map(|tab| tab.id).collect();
        let shown: HashSet<_> = self.tabs().map(|tab| tab.content.clone()).collect();
        let new = terminals.iter().map(|id| Content::Terminal(id.clone())).filter(|content| !shown.contains(content));
        let new: Vec<_> = new.collect();
        let changed = !gone.is_empty() || !new.is_empty();
        gone.into_iter().for_each(|tab| self.close(tab));
        for content in new {
            self.add(content, false);
        }
        changed
    }

    /// Makes one that was read from somewhere usable, whatever is in it.
    pub fn repair(&mut self) {
        let (mut groups, mut tabs) = (HashSet::new(), HashSet::new());
        let mut next = self.next;
        self.root.each_group(&mut |group| {
            group.tabs.retain(|tab| tabs.insert(tab.id) && tabs.len() < MOST_TABS);
            if !groups.insert(group.id) {
                group.tabs.clear();
            }
            group.active = group.active.min(group.tabs.len().saturating_sub(1));
            let ids = group.tabs.iter().map(|tab| tab.id.0).chain([group.id.0]);
            next = next.max(ids.max().unwrap_or_default().saturating_add(1));
        });
        self.root.each_part(&mut |part| part.share = part.share.clamp(1, WHOLE));
        self.next = next;
        self.tidy();
    }

    fn tidy(&mut self) {
        let groups: Vec<_> = self.groups().into_iter().map(|group| (group.id, group.tabs.is_empty())).collect();
        let root = std::mem::replace(&mut self.root, Node::Split { axis: Axis::Row, parts: Vec::new() });
        self.root = root.tidy().unwrap_or(Node::Group(Group { id: self.focus, tabs: Vec::new(), active: 0 }));
        if self.focused().is_none() {
            // The one before it moves into its place.
            let at = groups.iter().position(|(id, _)| *id == self.focus).unwrap_or_default();
            let left = |(id, is_empty): &(GroupId, bool)| (!is_empty).then_some(*id);
            let before = groups[..at].iter().rev().find_map(left);
            let next = before.or_else(|| groups[at..].iter().find_map(left));
            self.focus = next.unwrap_or_else(|| self.groups()[0].id);
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn terminal(name: &str) -> Content {
        Content::Terminal(SessionId::new(name))
    }

    /// Row as `a b`, column as `a / b`, the visible tab as `[a]`, and the focused group with a star.
    fn drawn(layout: &Layout) -> String {
        fn draw(node: &Node, focus: GroupId) -> String {
            match node {
                Node::Group(group) => {
                    let name = |(at, tab): (usize, &Tab)| {
                        let name = match &tab.content {
                            Content::Terminal(id) => id.to_string(),
                            other => format!("{other:?}"),
                        };
                        if at == group.active { format!("[{name}]") } else { name }
                    };
                    let tabs: Vec<_> = group.tabs.iter().enumerate().map(name).collect();
                    format!("{}{}", tabs.join(","), if group.id == focus { "*" } else { "" })
                }
                Node::Split { axis, parts } => {
                    let parts: Vec<_> = parts.iter().map(|part| draw(&part.node, focus)).collect();
                    format!("({})", parts.join(if *axis == Axis::Row { " " } else { " / " }))
                }
            }
        }
        draw(&layout.root, layout.focus)
    }

    fn layout(tabs: &[&str]) -> Layout {
        let mut layout = Layout::default();
        for name in tabs {
            layout.open(terminal(name));
        }
        layout
    }

    fn tab(layout: &Layout, name: &str) -> TabId {
        layout.find(&terminal(name)).unwrap()
    }

    /// Of the first split.
    fn border(layout: &Layout, at: usize) -> Border {
        let Node::Split { parts, .. } = &layout.root else { panic!("nothing is split") };
        Border::new(&[], parts, at).unwrap()
    }

    fn shares(layout: &Layout) -> Vec<u32> {
        let Node::Split { parts, .. } = &layout.root else { return Vec::new() };
        parts.iter().map(|part| part.share).collect()
    }

    #[test]
    fn given_open_tab_when_opening_the_same_again_then_it_is_shown_instead_of_doubled() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.split(Edge::Right, terminal("c"));

        // When
        layout.open(terminal("a"));

        // Then
        assert_eq!(drawn(&layout), "([a],b* [c])");
    }

    fn file(path: &str) -> Content {
        Content::File(FileName(path.into()))
    }

    /// Names of the files that have tabs, with a question mark where they are only looked at.
    fn files(layout: &Layout) -> Vec<String> {
        let name = |tab: &Tab| match &tab.content {
            Content::File(file) => Some(format!("{}{}", file.0.display(), if tab.is_preview { "?" } else { "" })),
            _ => None,
        };
        layout.tabs().filter_map(name).collect()
    }

    #[test]
    fn given_closed_tab_when_putting_it_back_then_it_is_where_it_was() {
        // Given
        let mut layout = layout(&["a", "b", "c"]);
        layout.split(Edge::Right, terminal("d"));
        let spot = layout.spot(tab(&layout, "b")).unwrap();
        layout.close(tab(&layout, "b"));

        // When
        layout.put_back(terminal("new"), &spot);

        // Then
        assert_eq!(drawn(&layout), "(a,[new],c* [d])");
    }

    #[test]
    fn given_split_that_is_gone_when_putting_its_tab_back_then_the_nearest_one_gets_it() {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        layout.split(Edge::Right, terminal("c"));
        let spot = layout.spot(tab(&layout, "c")).unwrap();
        layout.close(tab(&layout, "c"));
        layout.show(tab(&layout, "a"));

        // When
        layout.put_back(terminal("new"), &spot);

        // Then
        assert_eq!(drawn(&layout), "([a] b,[new]*)");
    }

    #[test]
    fn given_new_terminal_that_got_a_tab_already_when_putting_it_back_then_it_has_only_one() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.split(Edge::Right, terminal("c"));
        let spot = layout.spot(tab(&layout, "a")).unwrap();
        layout.close(tab(&layout, "a"));
        layout.follow(&["b", "c", "new"].map(SessionId::new));

        // When
        layout.put_back(terminal("new"), &spot);

        // Then
        assert_eq!(drawn(&layout), "([new],b* [c])");
    }

    #[test]
    fn given_file_that_is_looked_at_when_looking_at_others_then_only_a_kept_one_stays() {
        // Given
        let mut layout = layout(&["a"]);
        layout.peek(file("1"));

        // When
        let second = layout.peek(file("2"));
        let after_two = files(&layout);
        layout.pin(second);
        layout.peek(file("3"));
        layout.peek(file("2"));
        layout.peek(file("4"));

        // Then
        assert_eq!(after_two, ["2?"]);
        assert_eq!(files(&layout), ["2", "4?"]);
        assert_eq!(layout.current().map(|tab| &tab.content), Some(&file("4")));
    }

    #[test]
    fn given_tabs_of_files_when_a_folder_is_moved_then_they_show_the_files_where_they_are() {
        // Given
        let mut layout = Layout::default();
        let _ = ["src/a", "src/web/b", "srcs/c", "lib/a"].map(|path| layout.open(file(path)));

        // When
        layout.follow_move(Path::new("src"), Path::new("lib"));

        // Then
        assert_eq!(files(&layout), ["lib/a", "lib/web/b", "srcs/c"]);
    }

    #[rstest]
    #[case::right(Edge::Right, "([a] [b] [n]*)")]
    #[case::left(Edge::Left, "([a] [n]* [b])")]
    #[case::down(Edge::Down, "([a] ([b] / [n]*))")]
    #[case::up(Edge::Up, "([a] ([n]* / [b]))")]
    fn given_two_groups_side_by_side_when_splitting_then_a_row_grows_and_a_column_nests(
        #[case] edge: Edge,
        #[case] expected: &str,
    ) {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));

        // When
        layout.split(edge, terminal("n"));

        // Then
        assert_eq!(drawn(&layout), expected);
    }

    #[rstest]
    #[case::next_takes_its_place("b", "a,[c]*")]
    #[case::before_the_visible_one("a", "[b],c*")]
    #[case::after_the_visible_one("c", "a,[b]*")]
    fn given_three_tabs_when_closing_one_then_a_neighbor_or_the_same_one_is_visible(
        #[case] closed: &str,
        #[case] expected: &str,
    ) {
        // Given
        let mut layout = layout(&["a", "b", "c"]);
        layout.show(tab(&layout, "b"));

        // When
        layout.close(tab(&layout, closed));

        // Then
        assert_eq!(drawn(&layout), expected);
    }

    #[test]
    fn given_nested_split_when_its_last_tab_closes_then_the_rest_moves_up_and_is_focused() {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        layout.split(Edge::Down, terminal("c"));

        // When
        layout.close(tab(&layout, "c"));
        let after_first = drawn(&layout);
        layout.close(tab(&layout, "b"));
        let after_second = drawn(&layout);
        layout.close(tab(&layout, "a"));

        // Then
        assert_eq!([after_first.as_str(), &after_second, &drawn(&layout)], ["([a] [b]*)", "[a]*", "*"]);
        assert_eq!(layout.groups().len(), 1);
    }

    #[test]
    fn given_tab_of_another_group_when_moving_it_then_its_empty_group_goes() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.split(Edge::Right, terminal("c"));
        let first = layout.groups()[0].id;

        // When
        layout.move_to(tab(&layout, "c"), first, 0);

        // Then
        assert_eq!(drawn(&layout), "[c],a,b*");
    }

    #[test]
    fn given_tab_when_moving_it_beside_a_group_then_only_a_group_with_others_can_give_it() {
        // Given
        let mut several = layout(&["a", "b"]);
        let mut alone = layout(&["a"]);

        // When
        several.move_beside(tab(&several, "a"), several.focus, Edge::Down);
        alone.move_beside(tab(&alone, "a"), alone.focus, Edge::Down);

        // Then
        assert_eq!((drawn(&several).as_str(), drawn(&alone).as_str()), ("([b] / [a]*)", "[a]*"));
    }

    #[rstest]
    #[case::a_little(600, [600, 400])]
    #[case::too_far(1400, [920, 80])]
    #[case::back(-2000, [80, 920])]
    fn given_two_parts_when_dragging_their_border_then_neither_disappears(#[case] to: i32, #[case] expected: [u32; 2]) {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));

        // When
        let border = border(&layout, 0);
        layout.drag(&border, to);

        // Then
        assert_eq!(shares(&layout), expected);
    }

    #[test]
    fn given_parts_with_tiny_shares_when_taking_hold_of_their_border_then_it_stays_and_neither_disappears() {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        let mut tiny = [1, 2].into_iter();
        layout.root.each_part(&mut |part| part.share = tiny.next().unwrap());

        // When
        let border = border(&layout, 0);
        layout.drag(&border, 333);

        // Then
        assert_eq!(shares(&layout), [333, 666]);
    }

    #[test]
    fn given_three_parts_when_dragging_the_second_border_to_one_place_twice_then_it_stays_there_and_the_first_part_too()
    {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        layout.split(Edge::Right, terminal("c"));

        // When
        let border = border(&layout, 1);
        layout.drag(&border, 600);
        layout.drag(&border, 600);

        // Then
        assert_eq!(shares(&layout), [500, 100, 400]);
    }

    #[test]
    fn given_part_smaller_than_usual_when_dragging_its_border_out_and_back_then_it_neither_jumps_nor_stays_larger() {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        let mut small = [960, 40].into_iter();
        layout.root.each_part(&mut |part| part.share = small.next().unwrap());

        // When
        let border = border(&layout, 0);
        layout.drag(&border, 960);
        let held = shares(&layout);
        layout.drag(&border, 700);
        layout.drag(&border, 1000);

        // Then
        assert_eq!((held, shares(&layout)), (vec![960, 40], vec![960, 40]));
    }

    #[test]
    fn given_narrow_part_when_dragging_its_border_to_the_end_again_and_again_then_it_does_not_get_narrower() {
        // Given
        let mut layout = layout(&["a"]);
        ["b", "c", "d", "e"].iter().for_each(|name| {
            layout.split(Edge::Right, terminal(name));
        });
        let before = shares(&layout);

        // When
        (0..5).for_each(|_| {
            let border = border(&layout, 3);
            layout.drag(&border, 1200);
        });

        // Then
        assert_eq!((before, shares(&layout)), (vec![500, 250, 125, 62, 62], vec![500, 250, 125, 62, 62]));
    }

    #[test]
    fn given_held_border_when_a_terminal_beside_it_ends_then_no_other_border_moves_instead() {
        // Given
        let mut layout = layout(&["a"]);
        layout.split(Edge::Right, terminal("b"));
        layout.split(Edge::Right, terminal("c"));
        let border = border(&layout, 0);

        // When
        layout.follow(&[SessionId::new("b"), SessionId::new("c")]);
        let before = shares(&layout);
        let is_there = layout.drag(&border, 900);

        // Then
        assert_eq!((is_there, shares(&layout)), (false, before));
    }

    #[test]
    fn given_terminals_of_others_when_following_then_they_get_tabs_without_being_shown() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.open(Content::Agents);

        // When
        let changed = layout.follow(&[SessionId::new("b"), SessionId::new("new")]);
        let again = layout.follow(&[SessionId::new("b"), SessionId::new("new")]);

        // Then
        assert_eq!(drawn(&layout), "b,[Agents],new*");
        assert_eq!((changed, again), (true, false));
    }

    #[test]
    fn given_tabs_and_groups_when_stepping_past_the_end_then_it_starts_over() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.split(Edge::Right, terminal("c"));

        // When
        layout.step_group(Step::Next);
        layout.step_tab(Step::Next);
        let shown = drawn(&layout);
        layout.show_nth(8);

        // Then
        assert_eq!((shown.as_str(), drawn(&layout).as_str()), ("([a],b* [c])", "(a,[b]* [c])"));
    }

    #[test]
    fn given_layout_when_it_was_stored_then_it_is_the_same_and_new_tabs_get_new_ids() {
        // Given
        let mut layout = layout(&["a", "b"]);
        layout.split(Edge::Down, terminal("c"));

        // When
        let mut stored: Layout = serde_json::from_str(&serde_json::to_string(&layout).unwrap()).unwrap();
        let same = stored == layout;
        let new = stored.open(terminal("d"));

        // Then
        assert!(same);
        assert!(!layout.tabs().any(|tab| tab.id == new));
    }
}
