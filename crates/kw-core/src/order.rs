//! The order of the left panel: groups, and the projects of no group, which may stand anywhere between them.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::id::ProjectId;
use crate::project::Project;
use crate::ui::Ui;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    Group(String),
    Project(ProjectId),
}

/// Gives one the place of another one, and moves those between them.
pub fn put_at<T: PartialEq>(all: &mut Vec<T>, one: &T, onto: &T) {
    let place = |wanted: &T| all.iter().position(|own| own == wanted);
    if let (Some(from), Some(to)) = (place(one), place(onto)) {
        let one = all.remove(from);
        all.insert(to, one);
    }
}

fn group_of<'a>(projects: &'a [Project], id: &ProjectId) -> Option<&'a str> {
    projects.iter().find(|project| project.id == *id)?.group.as_deref()
}

impl Ui {
    /// Groups from the top.
    pub fn groups_in_order(&self) -> impl Iterator<Item = &str> {
        self.order.iter().filter_map(|place| match place {
            Place::Group(name) => Some(name.as_str()),
            Place::Project(_) => None,
        })
    }

    /// Fits the order to the projects there are now, after those before. Returns whether something was changed.
    ///
    /// Without an order, as from a version that had none, projects of no group come first. After that, what is new comes
    /// last.
    pub fn follow_projects(&mut self, before: &[Project], now: &[Project]) -> bool {
        let old = self.order.clone();
        self.follow_renamed(before, now);
        self.take_out(before, now);
        let used: BTreeSet<_> = now.iter().filter_map(|project| project.group.as_deref()).collect();
        let mut seen = BTreeSet::new();
        let groups = &self.groups;
        self.order.retain(|place| {
            let is_there = match place {
                Place::Group(name) => used.contains(name.as_str()) || groups.contains(name),
                Place::Project(id) => now
                    .iter()
                    .find(|project| project.id == *id)
                    .is_some_and(|project| project.group.is_none() || self.leaving.contains(id)),
            };
            is_there && seen.insert(place.clone())
        });
        let mut others: Vec<_> = used.into_iter().filter(|name| !self.groups.iter().any(|own| own == name)).collect();
        others.sort_by_key(|name| name.to_lowercase());
        let loose = self.sorted(now).into_iter().filter(|project| project.group.is_none());
        let loose = loose.map(|project| Place::Project(project.id.clone()));
        let groups = self.groups.iter().map(String::as_str).chain(others).map(|name| Place::Group(name.to_owned()));
        let new: Vec<_> = loose.chain(groups).filter(|place| seen.insert(place.clone())).collect();
        self.order.extend(new);
        self.order != old
    }

    /// When all projects of a group are together in one that nobody knew, another client has given it that name.
    fn follow_renamed(&mut self, before: &[Project], now: &[Project]) {
        let mut known: BTreeSet<_> = self.groups_in_order().map(str::to_owned).collect();
        for name in self.groups_in_order().map(str::to_owned).collect::<Vec<_>>() {
            let own: Vec<_> = before.iter().filter(|p| p.group.as_ref() == Some(&name)).map(|p| &p.id).collect();
            let Some(next) = own.first().and_then(|id| group_of(now, id)) else { continue };
            // Otherwise its projects were put into a group that is there already.
            if own.iter().all(|id| group_of(now, id) == Some(next)) && !known.contains(next) {
                self.rename_group(&name, next);
                known.insert(next.to_owned());
            }
        }
    }

    pub fn rename_group(&mut self, from: &str, to: &str) {
        let places = self.order.iter_mut().filter_map(|place| match place {
            Place::Group(name) => Some(name),
            Place::Project(_) => None,
        });
        places.chain(&mut self.groups).filter(|name| *name == from).for_each(|name| to.clone_into(name));
        if self.collapsed_groups.remove(from) {
            self.collapsed_groups.insert(to.to_owned());
        }
    }

    /// What has left its group stands right below it, unless the user has given it another place.
    fn take_out(&mut self, before: &[Project], now: &[Project]) {
        let left: Vec<_> = self.sorted(now).into_iter().filter(|project| project.group.is_none()).collect();
        // The last one first, because each goes to the same place.
        for id in left.into_iter().rev().map(|project| project.id.clone()) {
            let place = Place::Project(id.clone());
            let group = group_of(before, &id).map(|name| Place::Group(name.to_owned()));
            let at = self.order.iter().position(|other| Some(other) == group.as_ref());
            if let Some(at) = at.filter(|_| !self.order.contains(&place)) {
                self.order.insert(at + 1, place);
            }
        }
    }

    /// As the user has moved them. Of those that never were, the oldest is first.
    pub fn sorted<'a>(&self, projects: &'a [Project]) -> Vec<&'a Project> {
        let place = |project: &&Project| self.project_order.iter().position(|id| *id == project.id);
        let mut all: Vec<_> = projects.iter().collect();
        all.sort_by_key(|project| place(project).unwrap_or(usize::MAX));
        all
    }

    /// Gives a project a place of its own, above another one or at the bottom.
    pub fn stand(&mut self, id: &ProjectId, above: Option<&Place>) {
        let own = Place::Project(id.clone());
        self.order.retain(|place| *place != own);
        let at = self.order.iter().position(|place| Some(place) == above).unwrap_or(self.order.len());
        self.order.insert(at, own);
    }

    /// The same for one that is in a group still.
    pub fn leave(&mut self, id: &ProjectId, above: Option<&Place>) {
        self.stand(id, above);
        self.leaving.insert(id.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, group: Option<&str>) -> Project {
        let json = serde_json::json!({
            "id": id, "name": id, "kind": "git", "root": format!("/{id}"), "group": group, "added_at": 0,
        });
        serde_json::from_value(json).unwrap()
    }

    fn ordered(places: &[&str], groups: &[&str]) -> Ui {
        let place = |name: &&str| match name.strip_prefix("pr_") {
            Some(_) => Place::Project(ProjectId::new(*name)),
            None => Place::Group((*name).to_owned()),
        };
        let groups = groups.iter().map(|name| (*name).to_owned()).collect();
        Ui { order: places.iter().map(place).collect(), groups, ..Ui::default() }
    }

    fn shown(ui: &Ui) -> Vec<String> {
        let name = |place: &Place| match place {
            Place::Group(name) => name.clone(),
            Place::Project(id) => id.to_string(),
        };
        ui.order.iter().map(name).collect()
    }

    #[test]
    fn given_look_of_a_version_without_places_when_reading_it_then_everything_stands_where_it_stood() {
        // Given
        let mut ui = Ui::read(r#"{"groups":["Work","Empty"],"project_order":["pr_3","pr_1"]}"#);
        let projects = [
            project("pr_1", None),
            project("pr_2", Some("Work")),
            project("pr_3", None),
            project("pr_4", None),
            project("pr_5", Some("Play")),
        ];

        // When
        let is_changed = ui.follow_projects(&[], &projects);

        // Then
        assert_eq!(shown(&ui), ["pr_3", "pr_1", "pr_4", "Work", "Empty", "Play"]);
        assert!(is_changed);
    }

    #[test]
    fn given_groups_when_a_project_comes_then_it_is_at_the_bottom_also_after_a_restart() {
        // Given
        let mut ui = ordered(&["pr_1", "Work"], &["Work"]);
        let before = [project("pr_1", None), project("pr_2", Some("Work"))];
        let now = [&before[..], &[project("pr_3", None)]].concat();

        // When
        ui.follow_projects(&before, &now);
        let mut again = Ui::read(&serde_json::to_string(&ui).unwrap());
        let is_changed = again.follow_projects(&[], &now);

        // Then
        assert_eq!((shown(&again), is_changed), (["pr_1", "Work", "pr_3"].map(str::to_owned).to_vec(), false));
    }

    #[test]
    fn given_project_between_two_groups_when_another_one_goes_then_it_stays_there() {
        // Given
        let mut ui = ordered(&["Work", "pr_1", "Play", "pr_2"], &["Work", "Play"]);
        let before = [project("pr_1", None), project("pr_2", None)];

        // When
        ui.follow_projects(&before, &before[..1]);

        // Then
        assert_eq!(shown(&ui), ["Work", "pr_1", "Play"]);
    }

    #[test]
    fn given_group_that_only_its_projects_made_when_they_leave_it_then_they_take_its_place() {
        // Given
        let mut ui = ordered(&["Work", "Play"], &["Play"]);
        ui.project_order = ["pr_2", "pr_1"].map(ProjectId::new).to_vec();
        let before = ["pr_1", "pr_2"].map(|id| project(id, Some("Work")));
        let now = ["pr_1", "pr_2"].map(|id| project(id, None));

        // When
        ui.follow_projects(&before, &now);

        // Then
        assert_eq!(shown(&ui), ["pr_2", "pr_1", "Play"]);
    }

    #[test]
    fn given_project_on_its_own_when_it_goes_into_a_group_and_out_then_it_is_below_that_group() {
        // Given
        let mut ui = ordered(&["pr_1", "Work", "Play"], &["Work", "Play"]);
        let (loose, grouped) = ([project("pr_1", None)], [project("pr_1", Some("Work"))]);

        // When
        ui.follow_projects(&loose, &grouped);
        let inside = shown(&ui);
        ui.follow_projects(&grouped, &loose);

        // Then
        assert_eq!(
            (inside.as_slice(), shown(&ui).as_slice()),
            (["Work", "Play"].map(str::to_owned).as_slice(), ["Work", "pr_1", "Play"].map(str::to_owned).as_slice(),)
        );
    }

    #[test]
    fn given_project_on_its_way_out_of_a_group_when_something_else_happens_first_then_its_new_place_is_kept() {
        // Given
        let mut ui = ordered(&["Work", "Play"], &["Work", "Play"]);
        let (grouped, loose) = ([project("pr_1", Some("Play"))], [project("pr_1", None)]);

        // When
        ui.leave(&ProjectId::new("pr_1"), Some(&Place::Group("Work".to_owned())));
        ui.follow_projects(&grouped, &grouped);
        ui.follow_projects(&grouped, &loose);

        // Then
        assert_eq!(shown(&ui), ["pr_1", "Work", "Play"]);
    }

    #[test]
    fn given_name_that_is_stored_twice_when_reading_the_look_then_the_group_is_there_once() {
        // Given
        let mut ui = Ui::read(r#"{"groups":["Work","Work","Play"]}"#);

        // When
        ui.follow_projects(&[], &[project("pr_1", Some("Work"))]);

        // Then
        assert_eq!(shown(&ui), ["Work", "Play"]);
    }

    #[test]
    fn given_closed_group_between_others_when_another_client_renames_it_then_it_keeps_its_place_and_stays_closed() {
        // Given
        let mut ui = ordered(&["Work", "pr_2", "Play"], &["Work", "Play"]);
        ui.collapsed_groups = ["Work".to_owned()].into();
        let before = [project("pr_1", Some("Work")), project("pr_2", None)];
        let now = [project("pr_1", Some("Paid")), project("pr_2", None)];

        // When
        ui.follow_projects(&before, &now);

        // Then
        assert_eq!(
            (shown(&ui), ui.groups),
            (["Paid", "pr_2", "Play"].map(str::to_owned).to_vec(), vec!["Paid".to_owned(), "Play".to_owned()])
        );
        assert_eq!(ui.collapsed_groups, ["Paid".to_owned()].into());
    }
}
