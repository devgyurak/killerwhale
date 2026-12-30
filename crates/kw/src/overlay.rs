//! `kw changes --all` and `kw classes --all`: what all worktrees of a project have changed, laid over each other.

use std::collections::BTreeSet;

use kw_app::api::{Look, Reply, Request, State};
use kw_core::classes::{Change, ClassAnswer, ClassQuery, ClassReport, MOST_CLASSES};
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::overlay::{Fit, Share, SharedClass, SharedClasses, SharedFile, lay_classes, lay_files_with_caps};
use kw_core::path::FileName;
use kw_core::radar::Blind;
use kw_core::source_control::{ChangeSet, Scope, short_ref};
use serde::Serialize;

use crate::changes::letter;
use crate::classes::{relation_words, sign};
use crate::conflicts::{name, unseen};
use crate::{App, Result};

#[derive(Serialize)]
struct Files {
    /// What each is compared with, from where it left this.
    base: String,
    files: Vec<SharedFile>,
    /// Files that are not in it because a worktree has too many.
    left_out: u32,
    blind: Vec<Blind>,
}

#[derive(Serialize)]
struct Classes {
    base: String,
    #[serde(flatten)]
    classes: SharedClasses,
    /// Classes that are not in it because there are too many.
    hidden: usize,
    /// Files whose classes may be missing.
    broken: BTreeSet<String>,
    /// Files that were not read because there are too many.
    unread: u32,
    blind: Vec<Blind>,
}

fn names(state: &State, by: impl Iterator<Item = WorkspaceId>) -> String {
    let mut all: Vec<_> = by.map(|id| name(state, &id)).collect();
    all.dedup();
    all.join(", ")
}

fn fit(state: &State, fit: &Fit) -> Option<String> {
    match fit {
        Fit::Alone => None,
        Fit::Fits => Some("  no conflict".into()),
        Fit::Unknown => Some("  not known whether they conflict".into()),
        Fit::Conflicts(pairs) => {
            let pairs = pairs.iter().map(|(one, other)| format!("{} and {}", name(state, one), name(state, other)));
            Some(format!("  conflict: {}", pairs.collect::<Vec<_>>().join(", ")))
        }
    }
}

fn file_lines(state: &State, file: &SharedFile) -> String {
    let head = format!("{}{}", FileName(file.path.clone()).shown(), fit(state, &file.fit).unwrap_or_default());
    let own = file.by.iter().map(|share| {
        let lines = share.lines.map(|lines| format!("  +{} -{}", lines.added, lines.removed)).unwrap_or_default();
        let other = (share.path != file.path).then(|| format!("  as {}", FileName(share.path.clone()).shown()));
        format!("  {} {}{lines}{}", letter(share.kind), name(state, &share.workspace), other.unwrap_or_default())
    });
    std::iter::once(head).chain(own).collect::<Vec<_>>().join("\n")
}

fn class_lines(state: &State, class: &SharedClass, all: &SharedClasses) -> String {
    let by = |shares: &[Share]| names(state, shares.iter().map(|share| share.workspace.clone()));
    let kind = class.kind.label().map(|kind| format!("{kind} ")).unwrap_or_default();
    let place = class.place.as_ref().map(|place| format!("  {}:{}", FileName(place.path.clone()).shown(), place.first));
    // Those that did something else to it than the rest.
    let own = |share: &Share| if share.change == class.change { ' ' } else { sign(share.change) };
    let who = class.by.iter().map(|share| format!("{}{}", own(share), name(state, &share.workspace)));
    let who = who.collect::<Vec<_>>().join(",");
    let from = class.moved_from.as_ref().map(|from| format!("  moved from {from}")).unwrap_or_default();
    let head = format!("{} {kind}{}{}{from} {who}", sign(class.change), class.id, place.unwrap_or_default());
    let members = class.members.iter().map(|row| {
        let before = row.before.as_ref().map(|old| format!("  (was {})", old.signature())).unwrap_or_default();
        format!("  {} {}{before}  {}", sign(row.change), row.member.signature(), by(&row.by))
    });
    let relations = all.relations.iter().filter(|it| it.relation.from == class.id && it.change != Change::Same);
    let relations = relations.map(|it| {
        format!("  {} {}  {}", sign(it.change), relation_words(&it.relation), names(state, it.by.iter().cloned()))
    });
    std::iter::once(head).chain(members).chain(relations).collect::<Vec<_>>().join("\n")
}

/// What was asked of each worktree, for those that gave an answer.
type Answers<T> = (Vec<(WorkspaceId, T)>, Vec<Blind>);

impl App {
    fn default_branch(&mut self) -> Result<(ProjectId, String)> {
        let project = self.workspace(None)?.project;
        match self.ask(&Request::DefaultBranch { project: project.clone() })? {
            Reply::DefaultBranch(base) => Ok((project, base)),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }

    /// One worktree that cannot be read keeps nobody from seeing the others.
    fn of_each<T>(
        &mut self,
        state: &State,
        project: &ProjectId,
        look: &Look,
        take: impl Fn(Reply) -> Option<T>,
    ) -> Result<Answers<T>> {
        let (mut answers, mut blind) = (Vec::new(), Vec::new());
        for workspace in state.workspaces.iter().filter(|workspace| workspace.project == *project) {
            let id = workspace.id.clone();
            match self.client.request(&Request::Look { workspace: id.clone(), look: look.clone() }) {
                Ok(reply) => match take(reply) {
                    Some(answer) => answers.push((id, answer)),
                    None => return Err("unexpected answer".into()),
                },
                Err(kw_ipc::ClientError::Refused(failure)) => blind.push(Blind::new(id, &failure.message)),
                Err(e) => return Err(e.into()),
            }
        }
        Ok((answers, blind))
    }

    pub fn changes_of_all(&mut self) -> Result<()> {
        let (project, base) = self.default_branch()?;
        let state = self.state()?;
        let (sets, blind) = self.of_each(&state, &project, &Look::Since { base: Some(base.clone()) }, |reply| {
            if let Reply::ChangeSet(set) = reply { Some(*set) } else { None }
        })?;
        // Without an answer it is unknown whether they conflict, and said so.
        let findings = match self.ask(&Request::FindConflicts { project }) {
            Ok(Reply::Conflicts(findings)) => Some(findings),
            _ => None,
        };
        let layers = sets.iter().map(|(id, set): &(_, ChangeSet)| (id, &set.files[..]));
        let capped: std::collections::HashSet<_> =
            sets.iter().filter(|(_, set)| set.left_out > 0).map(|(id, _)| id.clone()).collect();
        let files = lay_files_with_caps(layers, findings.as_ref(), &capped);
        let left_out = sets.iter().map(|(_, set)| set.left_out).sum();
        let all = Files { base, files, left_out, blind };
        self.show(&all, || {
            let mut lines = vec![format!("since each left {}:", short_ref(&all.base))];
            lines.extend(all.files.iter().map(|file| file_lines(&state, file)));
            if all.files.is_empty() {
                lines[0] = format!("no worktree has changed anything since it left {}", short_ref(&all.base));
            }
            lines.extend((all.left_out > 0).then(|| format!("and {} more files", all.left_out)));
            lines.extend(unseen(&state, &all.blind));
            lines.join("\n")
        })
    }

    pub fn classes_of_all(&mut self) -> Result<()> {
        let (project, base) = self.default_branch()?;
        let state = self.state()?;
        let query = ClassQuery::Changes(Scope::Since(Some(base.clone())));
        let (reports, blind) = self.of_each(&state, &project, &Look::Classes { query }, |reply| match reply {
            Reply::Classes(ClassAnswer::Report(report)) => Some(*report),
            _ => None,
        })?;
        let mut classes = lay_classes(reports.iter().map(|(id, report): &(_, ClassReport)| (id, &report.changes)));
        let hidden = classes.limit(MOST_CLASSES) + reports.iter().map(|(_, it)| it.hidden as usize).sum::<usize>();
        let broken = reports.iter().flat_map(|(_, report)| report.broken.iter().cloned()).collect();
        let unread = reports.iter().map(|(_, report)| report.unread).max().unwrap_or(0);
        let all = Classes { base, classes, hidden, broken, unread, blind };
        self.show(&all, || {
            let is_changed = |class: &&SharedClass| {
                let of = |id: &str| all.classes.relations.iter().any(|it| it.relation.from == id && !it.by.is_empty());
                !class.by.is_empty() || of(&class.id)
            };
            let changed = all.classes.classes.iter().filter(is_changed);
            let mut lines = vec![format!("since each left {}:", short_ref(&all.base))];
            lines.extend(changed.map(|class| class_lines(&state, class, &all.classes)));
            if lines.len() == 1 {
                lines[0] = format!("no class has changed since the worktrees left {}", short_ref(&all.base));
            }
            lines.extend((all.hidden > 0).then(|| format!("and {} more classes", all.hidden)));
            lines.extend(
                (all.unread > 0)
                    .then(|| format!("{} files were not read; relations to their classes are missing", all.unread)),
            );
            let broken = all.broken.iter().map(String::as_str).collect::<Vec<_>>().join(", ");
            lines.extend((!broken.is_empty()).then(|| format!("could not be read completely: {broken}")));
            lines.extend(unseen(&state, &all.blind));
            lines.join("\n")
        })
    }
}
