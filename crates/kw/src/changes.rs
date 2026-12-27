//! `kw changes`

use kw_app::api::{Look, Reply, Request};
use kw_core::git::ChangeKind;
use kw_core::source_control::{Area, ChangedFile};

use crate::{App, Result};

pub(crate) fn letter(kind: ChangeKind) -> char {
    match kind {
        ChangeKind::Modified => 'M',
        ChangeKind::Added => 'A',
        ChangeKind::Deleted => 'D',
        ChangeKind::Renamed => 'R',
        ChangeKind::TypeChanged => 'T',
        ChangeKind::Untracked => 'U',
        ChangeKind::Conflicted => 'C',
        ChangeKind::Ignored => '!',
    }
}

fn line(file: &ChangedFile) -> String {
    let lines = file.lines.map(|lines| format!("  +{} -{}", lines.added, lines.removed)).unwrap_or_default();
    let from = file.original.as_ref().map(|path| format!("  from {}", path.display())).unwrap_or_default();
    format!("  {} {}{from}{lines}", letter(file.kind), file.path.display())
}

fn left_out(count: u32) -> Option<String> {
    (count > 0).then(|| format!("and {count} more files"))
}

impl App {
    pub fn changes(&mut self, worktree: Option<&str>, since: Option<Option<String>>) -> Result<()> {
        let workspace = self.workspace(worktree)?.id;
        let look = since.map_or(Look::Changes, |base| Look::Since { base });
        match self.ask(&Request::Look { workspace, look })? {
            Reply::WorkingTree(tree) => self.show(&tree, || {
                let area = |area, title: &str| {
                    let files: Vec<_> = tree.of(area).map(line).collect();
                    (!files.is_empty()).then(|| format!("{title}\n{}", files.join("\n")))
                };
                let parts = [
                    tree.operation.map(|operation| format!("a {} is not finished", operation.label())),
                    area(Area::Conflicts, "conflicts"),
                    area(Area::Changes, "changes"),
                    area(Area::Staged, "staged"),
                    left_out(tree.left_out),
                ];
                let parts: Vec<_> = parts.into_iter().flatten().collect();
                if parts.is_empty() { "nothing has changed".into() } else { parts.join("\n") }
            }),
            Reply::ChangeSet(set) => self.show(&set, || {
                let lines: Vec<_> = set.files.iter().map(line).chain(left_out(set.left_out)).collect();
                if lines.is_empty() { "nothing has changed".into() } else { lines.join("\n") }
            }),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }
}
