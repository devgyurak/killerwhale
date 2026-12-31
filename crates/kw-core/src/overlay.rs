//! The changes of several worktrees laid over each other: who has changed what, and what more than one has changed.
//! Nothing is merged, because that would hide it, and worktrees that conflict cannot be.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::classes::{
    Change, ClassChange, ClassChanges, ClassKind, Member, MemberChange, Place, Relation, RelationKind,
};
use crate::git::ChangeKind;
use crate::id::WorkspaceId;
use crate::path::any_path;
use crate::radar::{Clash, Findings};
use crate::source_control::{ChangedFile, LineCount, by_number};

/// What one worktree did to a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileShare {
    pub workspace: WorkspaceId,
    /// Where the file is there now, or was.
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub kind: ChangeKind,
    pub lines: Option<LineCount>,
}

/// Do the changes of several worktrees to a file go together?
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Only one has changed it.
    Alone,
    /// A checked trial merge found no conflict among the listed worktrees or with capped ones that may share it.
    Fits,
    /// These could not be merged with each other.
    Conflicts(Vec<(WorkspaceId, WorkspaceId)>),
    /// Nobody has tried to merge all of them yet.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedFile {
    /// As the worktrees call it, or before they gave it different names.
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub by: Vec<FileShare>,
    pub fit: Fit,
}

impl SharedFile {
    pub fn is_shared(&self) -> bool {
        self.fit != Fit::Alone
    }
}

struct Clashes<'a> {
    findings: Option<&'a Findings>,
    pairs: HashMap<&'a str, HashMap<&'a str, &'a Clash>>,
    named: HashMap<&'a Path, Vec<&'a Clash>>,
}

struct ClashCheck<'a> {
    clash: &'a Clash,
    other: &'a WorkspaceId,
    truncated: bool,
    file_shown: bool,
}

impl<'a> Clashes<'a> {
    fn new(findings: Option<&'a Findings>) -> Self {
        let mut pairs: HashMap<&'a str, HashMap<&'a str, &'a Clash>> = HashMap::new();
        let mut named: HashMap<&'a Path, Vec<&'a Clash>> = HashMap::new();
        if let Some(findings) = findings {
            for clash in &findings.clashes {
                if let Some(other) = clash.other.as_ref() {
                    pairs.entry(clash.one.as_str()).or_default().entry(other.as_str()).or_insert(clash);
                    pairs.entry(other.as_str()).or_default().entry(clash.one.as_str()).or_insert(clash);
                }
                for file in &clash.conflict.files {
                    named.entry(file.0.as_path()).or_default().push(clash);
                }
            }
        }
        Self { findings, pairs, named }
    }

    fn between(&self, one: &WorkspaceId, other: &WorkspaceId) -> Option<&'a Clash> {
        self.pairs.get(one.as_str())?.get(other.as_str()).copied()
    }
}

fn fit(name: &Path, by: &[FileShare], clashes: &Clashes<'_>) -> Fit {
    fit_with(name, by, clashes, None, None, None, None, None)
}

type Visible<'a> = &'a dyn Fn(&WorkspaceId, &Path) -> bool;

/// `findings` are those of the last look for conflicts. None when nobody has looked.
#[expect(clippy::too_many_arguments, reason = "the optional views shared by the full and isolated overlays")]
fn fit_with(
    name: &Path,
    by: &[FileShare],
    clashes: &Clashes<'_>,
    only: Option<&WorkspaceId>,
    originals: Option<&[PathBuf]>,
    hidden: Option<&HashSet<&WorkspaceId>>,
    capped: Option<&HashSet<&WorkspaceId>>,
    visible: Option<Visible<'_>>,
) -> Fit {
    let (mut conflicts, mut is_unknown) = (Vec::new(), false);
    let mut check = |at: usize, other_at: usize| -> bool {
        let (one, other) = (&by[at], &by[other_at]);
        if other.workspace == one.workspace {
            return true;
        }
        if only.is_some_and(|only| &one.workspace != only && &other.workspace != only) {
            return true;
        }
        let Some(findings) = clashes.findings else { return false };
        let is_known = |share: &FileShare| {
            findings.looked_at.contains(&share.workspace) && findings.blind_to(&share.workspace).is_none()
        };
        match clashes.between(&one.workspace, &other.workspace).map(|clash| &clash.conflict) {
            Some(conflict)
                if conflict.files.iter().any(|file| {
                    let path = file.0.as_path();
                    if only.is_some() {
                        let hidden_at = if at == 0 { other_at } else { at };
                        let same_file = originals.is_some_and(|names| names[hidden_at].as_path() == name);
                        path == name
                            || path == by[0].path.as_path()
                            || same_file && path == by[hidden_at].path.as_path()
                    } else {
                        path == name || path == one.path.as_path() || path == other.path.as_path()
                    }
                }) =>
            {
                let pair = (one.workspace.clone(), other.workspace.clone());
                if !conflicts.contains(&pair) {
                    conflicts.push(pair);
                }
            }
            // Not all of its files are named.
            Some(conflict) if conflict.count as usize > conflict.files.len() => is_unknown = true,
            _ => is_unknown |= !is_known(one) || !is_known(other),
        }
        true
    };
    if only.is_some() {
        for other_at in 1..by.len() {
            if !check(0, other_at) {
                return Fit::Unknown;
            }
        }
    } else {
        for at in 0..by.len() {
            for other_at in (at + 1)..by.len() {
                if !check(at, other_at) {
                    return Fit::Unknown;
                }
            }
        }
    }
    if let Some(only) = only
        && let Some(findings) = clashes.findings
    {
        for clash in &findings.clashes {
            let other = if &clash.one == only {
                clash.other.as_ref()
            } else if clash.other.as_ref() == Some(only) {
                Some(&clash.one)
            } else {
                None
            };
            let Some(other) = other.filter(|other| *other != only) else { continue };
            if hidden.is_some_and(|hidden| !hidden.contains(other)) {
                continue;
            }
            let named = clash
                .conflict
                .files
                .iter()
                .any(|file| file.0.as_path() == name || file.0.as_path() == by[0].path.as_path());
            if named {
                let pair = (only.clone(), other.clone());
                let known =
                    conflicts.iter().any(|(one, two)| (one == only && two == other) || (two == only && one == other));
                if !known {
                    conflicts.push(pair);
                }
            } else {
                let truncated = clash.conflict.count as usize > clash.conflict.files.len();
                let file_shown = clash
                    .conflict
                    .files
                    .iter()
                    .all(|file| visible.is_some_and(|visible| visible(other, file.0.as_path())));
                let capped_other = capped.is_some_and(|capped| capped.contains(other));
                if (capped_other && (!file_shown || truncated))
                    || (by.iter().any(|share| share.workspace == *other) && truncated)
                {
                    is_unknown = true;
                }
            }
        }
    }
    let mut may_share = false;
    if let Some(capped) = capped
        && !capped.is_empty()
    {
        if let Some(findings) = clashes.findings {
            let unverified = |workspace: &WorkspaceId| {
                !findings.looked_at.contains(workspace) || findings.blind_to(workspace).is_some()
            };
            if capped.iter().any(|workspace| unverified(workspace))
                || by.iter().any(|share| unverified(&share.workspace))
            {
                is_unknown = true;
            } else if by.iter().all(|share| share.workspace == by[0].workspace)
                && capped.iter().any(|workspace| !by.iter().any(|share| &share.workspace == *workspace))
            {
                may_share = true;
            }
        } else {
            is_unknown = true;
        }
    }
    match () {
        () if !conflicts.is_empty() => Fit::Conflicts(conflicts),
        () if is_unknown => Fit::Unknown,
        () if by.iter().all(|share| share.workspace == by[0].workspace) && !may_share => Fit::Alone,
        () => Fit::Fits,
    }
}

/// Puts files together that got the same name in different worktrees, such as a new one and one that was moved there.
fn with_one_place<'a>(
    found: Vec<(&'a Path, Vec<FileShare>)>,
    order: &[&WorkspaceId],
) -> Vec<(&'a Path, Vec<FileShare>)> {
    let found = found.into_iter().map(|(name, by)| (name, by.into_iter().map(|share| (share, ())).collect()));
    with_each_place(found.collect(), order)
        .into_iter()
        .map(|(name, by)| (name, by.into_iter().map(|(share, ())| share).collect()))
        .collect()
}

fn with_each_place<'a, T>(
    found: Vec<(&'a Path, Vec<(FileShare, T)>)>,
    order: &[&WorkspaceId],
) -> Vec<(&'a Path, Vec<(FileShare, T)>)> {
    let mut there: HashMap<PathBuf, Vec<(usize, WorkspaceId)>> = HashMap::new();
    let mut all: Vec<(&'a Path, Vec<(FileShare, T)>)> = Vec::new();
    for (name, by) in found {
        let is_met = |item: &(FileShare, T)| {
            let known = there.get(&item.0.path)?.iter();
            known.filter(|(_, other)| *other != item.0.workspace).map(|(at, _)| *at).next()
        };
        let mut met: Vec<_> = by.iter().filter_map(is_met).collect();
        met.sort_unstable();
        met.dedup();
        let at = met.first().copied().unwrap_or(all.len());
        if at == all.len() {
            all.push((name, Vec::new()));
        }
        // It can be what holds two others together.
        let mut joined: Vec<_> = met.iter().skip(1).flat_map(|other| std::mem::take(&mut all[*other].1)).collect();
        joined.extend(by);
        for item in &joined {
            there.entry(item.0.path.clone()).or_default().push((at, item.0.workspace.clone()));
        }
        all[at].1.extend(joined);
        if met.len() > 1 {
            there.values_mut().flatten().filter(|(own, _)| met.contains(own)).for_each(|(own, _)| *own = at);
        }
    }
    all.retain(|(_, by)| !by.is_empty());
    for (_, by) in &mut all {
        by.sort_by_key(|(share, _)| order.iter().position(|own| **own == share.workspace));
    }
    all
}

fn grouped<'a>(
    layers: impl IntoIterator<Item = (&'a WorkspaceId, &'a [ChangedFile])>,
) -> Vec<(&'a Path, Vec<FileShare>)> {
    let mut places: HashMap<&Path, usize> = HashMap::new();
    let mut found: Vec<(&Path, Vec<FileShare>)> = Vec::new();
    let mut order = Vec::new();
    for (workspace, files) in layers {
        order.push(workspace);
        for file in files {
            // One that was renamed here may have its old name elsewhere.
            let name = file.original.as_deref().unwrap_or(&file.path);
            let at = *places.entry(name).or_insert_with(|| {
                found.push((name, Vec::new()));
                found.len() - 1
            });
            let (workspace, path) = (workspace.clone(), file.path.clone());
            found[at].1.push(FileShare { workspace, path, kind: file.kind, lines: file.lines });
        }
    }
    with_one_place(found, &order)
}

fn sort_files(files: &mut [SharedFile]) {
    let rank = |file: &SharedFile| {
        let owners: HashSet<&WorkspaceId> = file.by.iter().map(|share| &share.workspace).collect();
        if matches!(file.fit, Fit::Conflicts(_)) {
            0
        } else if owners.len() > 1 {
            1
        } else {
            2
        }
    };
    files.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| by_number(&a.path, &b.path)));
}

/// Files that conflict first, then those that several have changed, then the others.
pub fn lay_files<'a>(
    layers: impl IntoIterator<Item = (&'a WorkspaceId, &'a [ChangedFile])>,
    findings: Option<&Findings>,
) -> Vec<SharedFile> {
    lay_files_with_caps(layers, findings, &HashSet::new())
}

/// Files with knowledge of which worktrees had capped lists, so omitted clashes can be kept as unknown.
pub fn lay_files_with_caps<'a>(
    layers: impl IntoIterator<Item = (&'a WorkspaceId, &'a [ChangedFile])>,
    findings: Option<&Findings>,
    capped: &HashSet<WorkspaceId>,
) -> Vec<SharedFile> {
    let layers: Vec<_> = layers.into_iter().collect();
    let workspaces: HashSet<&WorkspaceId> = layers.iter().map(|(id, _)| *id).collect();
    let changed: HashSet<&WorkspaceId> =
        layers.iter().filter(|(id, files)| !files.is_empty() || capped.contains(*id)).map(|(id, _)| *id).collect();
    let visible: HashMap<&WorkspaceId, HashSet<&Path>> = layers
        .iter()
        .map(|(id, files)| {
            let paths = files
                .iter()
                .flat_map(|file| [Some(file.path.as_path()), file.original.as_deref()].into_iter().flatten())
                .collect();
            (*id, paths)
        })
        .collect();
    let clashes = Clashes::new(findings);
    let mut involving: HashMap<&WorkspaceId, Vec<ClashCheck>> = HashMap::new();
    if let Some(findings) = findings {
        for clash in &findings.clashes {
            let Some(other) = clash.other.as_ref() else { continue };
            if clash.one == *other || !workspaces.contains(&clash.one) || !workspaces.contains(other) {
                continue;
            }
            let truncated = clash.conflict.count as usize > clash.conflict.files.len();
            let shown_in = |workspace: &WorkspaceId| {
                clash
                    .conflict
                    .files
                    .iter()
                    .all(|file| visible.get(workspace).is_some_and(|paths| paths.contains(file.0.as_path())))
            };
            involving.entry(&clash.one).or_default().push(ClashCheck {
                clash,
                other,
                truncated,
                file_shown: shown_in(other),
            });
            involving.entry(other).or_default().push(ClashCheck {
                clash,
                other: &clash.one,
                truncated,
                file_shown: shown_in(&clash.one),
            });
        }
    }
    let shared = |(name, by): (&Path, Vec<FileShare>)| {
        let is_agreed = by.iter().all(|share| share.path == by[0].path);
        let path = if is_agreed { by[0].path.clone() } else { name.to_owned() };
        let mut fit = fit(name, &by, &clashes);
        let mut pairs = match &fit {
            Fit::Conflicts(pairs) => pairs.clone(),
            _ => Vec::new(),
        };
        let mut unknown = matches!(fit, Fit::Unknown);
        let mut names: Vec<&Path> = vec![name];
        names.extend(by.iter().map(|share| share.path.as_path()));
        let named_clashes: HashSet<*const Clash> = names
            .iter()
            .filter_map(|file| clashes.named.get(*file))
            .flatten()
            .map(|clash| std::ptr::from_ref(*clash))
            .collect();
        for share in &by {
            let Some(checks) = involving.get(&share.workspace) else { continue };
            for check in checks {
                let clash = check.clash;
                let other = check.other;
                if named_clashes.contains(&std::ptr::from_ref(clash)) {
                    let known = pairs.iter().any(|(one, two)| {
                        (one == &share.workspace && two == other) || (two == &share.workspace && one == other)
                    });
                    if !known {
                        pairs.push((share.workspace.clone(), other.clone()));
                    }
                } else if (capped.contains(other) && (!check.file_shown || check.truncated))
                    || (by.iter().any(|own| own.workspace == *other) && check.truncated)
                {
                    unknown = true;
                }
            }
        }
        if let Some(findings) = clashes.findings {
            for clash in &findings.clashes {
                if clash.conflict.count as usize <= clash.conflict.files.len() {
                    continue;
                }
                let Some(other) = clash.other.as_ref() else { continue };
                if named_clashes.contains(&std::ptr::from_ref(clash)) {
                    continue;
                }
                let one_relevant = capped.contains(&clash.one) || by.iter().any(|share| share.workspace == clash.one);
                let other_relevant = capped.contains(other) || by.iter().any(|share| share.workspace == *other);
                if one_relevant && other_relevant {
                    unknown = true;
                }
            }
        }
        for file in &names {
            let Some(clashing) = clashes.named.get(*file) else { continue };
            for clash in clashing {
                let Some(other) = clash.other.as_ref() else { continue };
                if !workspaces.contains(&clash.one) || !workspaces.contains(other) {
                    continue;
                }
                let pair = (clash.one.clone(), other.clone());
                let known = pairs
                    .iter()
                    .any(|(one, two)| (one == &pair.0 && two == &pair.1) || (one == &pair.1 && two == &pair.0));
                if !known {
                    pairs.push(pair);
                }
            }
        }
        let mut additional = false;
        let capped_peers: Vec<&WorkspaceId> = capped
            .iter()
            .filter(|id| changed.contains(*id) && !by.iter().any(|share| &share.workspace == *id))
            .collect();
        if changed.len() > 1 && !capped_peers.is_empty() {
            match clashes.findings {
                None => unknown = true,
                Some(findings) => {
                    let is_unverified =
                        |id: &WorkspaceId| !findings.looked_at.contains(id) || findings.blind_to(id).is_some();
                    if capped_peers.iter().any(|id| is_unverified(id))
                        || by.iter().any(|share| is_unverified(&share.workspace))
                    {
                        unknown = true;
                    } else if by.iter().all(|share| share.workspace == by[0].workspace) {
                        additional = true;
                    }
                }
            }
        }
        if !pairs.is_empty() {
            fit = Fit::Conflicts(pairs);
        } else if unknown {
            fit = Fit::Unknown;
        } else if additional {
            fit = Fit::Fits;
        }
        SharedFile { path, fit, by }
    };
    let mut files: Vec<_> = grouped(layers).into_iter().map(shared).collect();
    sort_files(&mut files);
    files
}

/// The files of one worktree, each on its own, with the conflicts it has with hidden worktrees.
pub fn lay_files_isolated<'a>(
    layers: impl IntoIterator<Item = (&'a WorkspaceId, &'a [ChangedFile])>,
    findings: Option<&Findings>,
    isolated: &WorkspaceId,
    capped: &HashSet<WorkspaceId>,
) -> Vec<SharedFile> {
    let layers: Vec<_> = layers.into_iter().collect();
    let clashes = Clashes::new(findings);
    let hidden_layers: Vec<_> = layers.iter().copied().filter(|&(id, _)| id != isolated).collect();
    let hidden_ids: HashSet<&WorkspaceId> = hidden_layers
        .iter()
        .filter(|(id, files)| !files.is_empty() || capped.contains(*id))
        .map(|(id, _)| *id)
        .collect();
    let capped_ids: HashSet<&WorkspaceId> = hidden_ids.iter().copied().filter(|id| capped.contains(*id)).collect();
    let mut places: HashMap<&Path, usize> = HashMap::new();
    let mut found: Vec<(&Path, Vec<(FileShare, PathBuf)>)> = Vec::new();
    let mut order = Vec::new();
    for &(workspace, files) in &hidden_layers {
        order.push(workspace);
        for file in files {
            let name = file.original.as_deref().unwrap_or(&file.path);
            let at = *places.entry(name).or_insert_with(|| {
                found.push((name, Vec::new()));
                found.len() - 1
            });
            let share =
                FileShare { workspace: workspace.clone(), path: file.path.clone(), kind: file.kind, lines: file.lines };
            found[at].1.push((share, name.to_path_buf()));
        }
    }
    let hidden = with_each_place(found, &order);
    let mut by_name: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    let mut by_path: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    for (index, (_, entries)) in hidden.iter().enumerate() {
        for (share, name) in entries {
            by_name.entry(name.clone()).or_default().push(index);
            by_path.entry(share.path.clone()).or_default().push(index);
        }
    }
    let visible: HashMap<&WorkspaceId, HashSet<&Path>> = layers
        .iter()
        .map(|(id, files)| {
            let paths = files
                .iter()
                .flat_map(|file| [Some(file.path.as_path()), file.original.as_deref()].into_iter().flatten())
                .collect();
            (*id, paths)
        })
        .collect();
    let is_visible =
        |workspace: &WorkspaceId, path: &Path| visible.get(workspace).is_some_and(|paths| paths.contains(path));
    let own_paths: HashSet<&Path> = layers
        .iter()
        .filter(|&&(id, _)| id == isolated)
        .flat_map(|(_, files)| files.iter().map(|file| file.path.as_path()))
        .collect();
    let mut files = Vec::new();
    for &(workspace, own) in layers.iter().filter(|&&(id, _)| id == isolated) {
        for file in own {
            let name = file.original.as_deref().unwrap_or(&file.path);
            let mut adjacent: Vec<usize> = Vec::new();
            if let Some(indices) = by_name.get(name) {
                adjacent.extend(indices);
            }
            if let Some(indices) = by_path.get(&file.path) {
                adjacent.extend(indices);
            }
            adjacent.sort_unstable();
            adjacent.dedup();
            let share =
                FileShare { workspace: workspace.clone(), path: file.path.clone(), kind: file.kind, lines: file.lines };
            let mut by = vec![share.clone()];
            let mut originals = vec![name.to_path_buf()];
            for index in adjacent {
                let entries = &hidden[index].1;
                let has_split = entries.iter().enumerate().any(|(at, (share, _))| {
                    entries[at + 1..]
                        .iter()
                        .any(|(other, _)| other.workspace == share.workspace && other.path == share.path)
                });
                for (hidden_share, hidden_name) in entries {
                    let direct = hidden_name.as_path() == name || hidden_share.path == file.path;
                    let named_by_clash = clashes.findings.is_some_and(|findings| {
                        findings.clashes.iter().any(|clash| {
                            let other = if &clash.one == isolated {
                                clash.other.as_ref()
                            } else if clash.other.as_ref() == Some(isolated) {
                                Some(&clash.one)
                            } else {
                                None
                            };
                            other == Some(&hidden_share.workspace)
                                && clash.conflict.files.iter().any(|file| {
                                    file.0.as_path() == hidden_share.path.as_path()
                                        || file.0.as_path() == hidden_name.as_path()
                                })
                        })
                    });
                    if !direct && (own_paths.contains(hidden_share.path.as_path()) || (!has_split && !named_by_clash)) {
                        continue;
                    }
                    let original = if direct { hidden_name.clone() } else { name.to_path_buf() };
                    let is_known = |(known, known_name): (&FileShare, &PathBuf)| {
                        known.workspace == hidden_share.workspace
                            && known.path == hidden_share.path
                            && known.kind == hidden_share.kind
                            && known.lines == hidden_share.lines
                            && known_name == &original
                    };
                    if !by.iter().skip(1).zip(originals.iter().skip(1)).any(is_known) {
                        originals.push(original);
                        by.push(hidden_share.clone());
                    }
                }
            }
            files.push(SharedFile {
                path: file.path.clone(),
                by: vec![share],
                fit: fit_with(
                    name,
                    &by,
                    &clashes,
                    Some(isolated),
                    Some(&originals),
                    Some(&hidden_ids),
                    Some(&capped_ids),
                    Some(&is_visible),
                ),
            });
        }
    }
    sort_files(&mut files);
    files
}

/// What one worktree did to a class or to a member of it, and where that is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub workspace: WorkspaceId,
    pub change: Change,
    pub place: Option<Place>,
}

/// The same change of one or more worktrees. Two that changed a member in different ways have a line each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedMember {
    pub member: Member,
    pub change: Change,
    /// Only where the signature is another one.
    pub before: Option<Member>,
    pub by: Vec<Share>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedClass {
    /// Unique among these.
    pub id: String,
    pub name: String,
    pub space: String,
    pub kind: ClassKind,
    /// `Changed` when worktrees did different things to it.
    pub change: Change,
    pub moved_from: Option<String>,
    /// Where it is under this name. Where each worktree has it is told with that.
    pub place: Option<Place>,
    /// The worktrees that changed it. Empty for one that is only next to a change.
    pub by: Vec<Share>,
    /// Those that changed.
    pub members: Vec<SharedMember>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedRelation {
    pub relation: Relation,
    pub change: Change,
    pub by: Vec<WorkspaceId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedClasses {
    pub classes: Vec<SharedClass>,
    pub relations: Vec<SharedRelation>,
    /// Names for which no relation is drawn although there may be one.
    pub unresolved: BTreeSet<String>,
}

/// Several are only the same when all of them did the same.
fn together(mut changes: impl Iterator<Item = Change>) -> Change {
    let Some(first) = changes.next() else { return Change::Same };
    if changes.all(|change| change == first) { first } else { Change::Changed }
}

fn first_place(places: &[Place]) -> Option<Place> {
    places.first().cloned()
}

/// Where a class is: two of one name may be in different spaces of a file, and two of one space in different files.
type Home<'a> = (&'a str, &'a Path);

fn home_now(class: &ClassChange) -> Option<Home<'_>> {
    class.class.places.first().map(|place| (class.class.space.as_str(), &*place.path))
}

fn home_before(class: &ClassChange) -> Option<Home<'_>> {
    let origin = class.origin.as_ref()?;
    origin.place.as_ref().map(|place| (origin.space.as_str(), &*place.path))
}

fn are_equal<T: PartialEq>(one: Option<T>, other: Option<T>) -> bool {
    one.is_some() && one == other
}

/// The classes of each worktree with their name and home, also those that are gone there.
type Homes<'a> = HashSet<(&'a WorkspaceId, &'a str, Home<'a>)>;

/// Both were there before, and what they were in is another one, as when the worktrees began at different commits. The id
/// says that they are the same, unless one worktree has another class where the other one has this.
fn had_one_id(homes: &Homes<'_>, one: (&WorkspaceId, &ClassChange), other: (&WorkspaceId, &ClassChange)) -> bool {
    let has_another = |workspace, there: &ClassChange| {
        let theirs = [home_now(there), home_before(there)];
        theirs.into_iter().flatten().any(|home| homes.contains(&(workspace, there.class.name.as_str(), home)))
    };
    let id = |class: &ClassChange| class.origin.as_ref().map(|origin| origin.id.clone());
    are_equal(id(one.1), id(other.1)) && !has_another(one.0, other.1) && !has_another(other.0, one.1)
}

/// Both are new, and each is a part of the same.
fn is_part(one: &ClassChange, other: &ClassChange) -> bool {
    let is_beside = |a: &Place| other.class.places.iter().any(|b| a.path == b.path);
    one.origin.is_none() && other.origin.is_none() && one.class.places.iter().any(is_beside)
}

fn add_member(members: &mut Vec<SharedMember>, workspace: &WorkspaceId, own: &MemberChange) {
    let share = Share { workspace: workspace.clone(), change: own.change, place: first_place(&own.member.places) };
    let signature = own.member.signature();
    let is_it = |known: &&mut SharedMember| {
        known.change == own.change
            && known.member.kind == own.member.kind
            && known.member.from == own.member.from
            && known.member.signature() == signature
            // Another number means other text.
            && known.member.text == own.member.text
            // Two of the same name in one worktree are two.
            && known.by.iter().all(|by| by.workspace != *workspace)
    };
    if let Some(known) = members.iter_mut().find(is_it) {
        known.by.push(share);
        return;
    }
    let (member, before) = (own.member.clone(), own.before.clone());
    // Below the others of its name, so that it is seen what each has made of it.
    let near = members.iter().rposition(|known| known.member.name == member.name);
    let at = near.map_or(members.len(), |near| near + 1);
    members.insert(at, SharedMember { member, change: own.change, before, by: vec![share] });
}

/// Whether a class of another worktree is the same as one of this.
type Sign<'a> = dyn Fn(&WorkspaceId, &ClassChange, &ClassChange) -> bool + 'a;

/// Classes are put together by name and file.
pub fn lay_classes<'a>(layers: impl IntoIterator<Item = (&'a WorkspaceId, &'a ClassChanges)>) -> SharedClasses {
    let layers: Vec<_> = layers.into_iter().collect();
    let homes = layers.iter().flat_map(|(workspace, changes)| {
        let homes =
            |class: &'a ClassChange| [home_now(class), home_before(class)].map(|home| (&*class.class.name, home));
        let homes = changes.classes.iter().flat_map(homes);
        let others = changes.namesakes.iter().map(|it| (&*it.name, Some((&*it.space, &*it.path))));
        homes.chain(others).filter_map(|(name, home)| Some((*workspace, name, home?)))
    });
    let homes: Homes<'_> = homes.collect();
    let mut named: HashMap<(&str, &str, bool), Vec<usize>> = HashMap::new();
    let mut found: Vec<Vec<(&WorkspaceId, &ClassChange)>> = Vec::new();
    let (mut ends, mut unresolved) = (Vec::new(), BTreeSet::new());
    for (workspace, changes) in layers {
        let keys_of = |class: &'a ClassChange| {
            let of = &class.class;
            let spaces = [Some(of.space.as_str()), class.moved_from.as_deref()].into_iter().flatten();
            spaces.map(|space| (of.name.as_str(), space, of.kind == ClassKind::File))
        };
        let signs: [&Sign<'_>; 4] = [
            &|_, known, class| are_equal(home_before(known), home_before(class)),
            &|_, known, class| are_equal(home_now(known), home_now(class)),
            &|_, known, class| is_part(known, class),
            &|by, known, class| had_one_id(&homes, (by, known), (workspace, class)),
        ];
        // The surest sign first, of all classes, so that none gets the box of another one that has more right to it.
        let mut places: Vec<Option<usize>> = vec![None; changes.classes.len()];
        // Two of one worktree are never the same.
        let mut taken = HashSet::new();
        for is_it in signs {
            for (place, class) in places.iter_mut().zip(&changes.classes).filter(|(place, _)| place.is_none()) {
                let mut alike = keys_of(class).filter_map(|key| named.get(&key)).flatten().copied();
                *place = alike
                    .find(|at| !taken.contains(at) && found[*at].iter().any(|(by, known)| is_it(by, known, class)));
                taken.extend(*place);
            }
        }
        let mut own: HashMap<&str, usize> = HashMap::new();
        for (class, at) in changes.classes.iter().zip(places) {
            let at = at.unwrap_or_else(|| {
                found.push(Vec::new());
                found.len() - 1
            });
            for key in keys_of(class) {
                let known = named.entry(key).or_default();
                if !known.contains(&at) {
                    known.push(at);
                }
            }
            found[at].push((workspace, class));
            own.insert(&class.class.id, at);
        }
        let drawn = changes.relations.iter().filter_map(|it| {
            let (from, to) = (own.get(it.relation.from.as_str())?, own.get(it.relation.to.as_str())?);
            Some((workspace, *from, *to, it))
        });
        ends.extend(drawn);
        unresolved.extend(changes.unresolved.iter().map(|it| it.name.clone()));
    }

    let mut taken = HashSet::new();
    let mut classes = Vec::new();
    for layers in &found {
        let changed: Vec<_> = layers.iter().filter(|(_, class)| class.change != Change::Same).collect();
        // One that is gone here may be there elsewhere, and that one tells more. One that has moved says where it is now.
        let is_there = |class: &ClassChange| class.change != Change::Removed;
        let moved = changed.iter().find(|(_, class)| is_there(class) && class.moved_from.is_some());
        let has_other_file = |class: &ClassChange| class.origin.is_some() && home_before(class) != home_now(class);
        let moved = moved.or_else(|| changed.iter().find(|(_, class)| is_there(class) && has_other_file(class)));
        let best = moved.or_else(|| changed.iter().find(|(_, class)| is_there(class))).or(changed.first());
        let (_, best) = best.copied().unwrap_or(&layers[0]);
        let own = &best.class;
        let mut id = own.id.clone();
        while !taken.insert(id.clone()) {
            let file = own.places.first().map(|place| place.path.display().to_string()).unwrap_or_default();
            id = format!("{id}@{file}");
        }
        let mut members = Vec::new();
        for (workspace, class) in &changed {
            let own = class.members.iter().filter(|member| member.change != Change::Same);
            own.for_each(|member| add_member(&mut members, workspace, member));
        }
        let share = |(workspace, class): &&(&WorkspaceId, &ClassChange)| Share {
            workspace: (*workspace).clone(),
            change: class.change,
            place: first_place(&class.class.places),
        };
        classes.push(SharedClass {
            id,
            name: own.name.clone(),
            space: own.space.clone(),
            kind: own.kind,
            change: together(changed.iter().map(|(_, class)| class.change)),
            moved_from: changed.iter().find_map(|(_, class)| class.moved_from.clone()),
            place: first_place(&own.places),
            by: changed.iter().map(share).collect(),
            members,
        });
    }

    let mut lines: HashMap<(usize, usize, RelationKind), usize> = HashMap::new();
    let mut relations: Vec<(SharedRelation, Vec<Change>)> = Vec::new();
    for (workspace, from, to, it) in ends {
        let at = *lines.entry((from, to, it.relation.kind)).or_insert_with(|| {
            let (from, to) = (classes[from].id.clone(), classes[to].id.clone());
            let relation = Relation { from, to, ..it.relation.clone() };
            relations.push((SharedRelation { relation, change: Change::Same, by: Vec::new() }, Vec::new()));
            relations.len() - 1
        });
        if it.change != Change::Same {
            let (relation, changes) = &mut relations[at];
            if changes.is_empty() {
                relation.relation.amount = it.relation.amount;
                relation.relation.members.clone_from(&it.relation.members);
            }
            changes.push(it.change);
            relation.by.push(workspace.clone());
        }
    }
    let relations = relations.into_iter();
    let relations = relations.map(|(line, changes)| SharedRelation { change: together(changes.into_iter()), ..line });
    SharedClasses { classes, relations: relations.collect(), unresolved }
}

impl SharedClasses {
    /// Drops what is too much, and tells how many classes that were. What several have changed stays longest, and what
    /// nobody has changed goes first.
    pub fn limit(&mut self, most: usize) -> usize {
        let left_out = self.classes.len().saturating_sub(most);
        if left_out > 0 {
            self.classes.sort_by_key(|class| Reverse(class.by.len().min(2)));
            self.classes.truncate(most);
            let kept: HashSet<_> = self.classes.iter().map(|class| class.id.as_str()).collect();
            self.relations
                .retain(|it| kept.contains(it.relation.from.as_str()) && kept.contains(it.relation.to.as_str()));
        }
        left_out
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::classes::{Class, ClassMap, MemberKind, Visibility, compare};
    use crate::id::ProjectId;
    use crate::path::FileName;
    use crate::radar::{Blind, Clash, Conflict};
    use crate::source_control::Area;

    fn id(name: &str) -> WorkspaceId {
        WorkspaceId::new(name)
    }

    fn file(path: &str, original: Option<&str>) -> ChangedFile {
        ChangedFile {
            path: path.into(),
            original: original.map(Into::into),
            area: Area::Changes,
            kind: if original.is_some() { ChangeKind::Renamed } else { ChangeKind::Modified },
            conflict: None,
            submodule: None,
            lines: Some(LineCount { added: 1, removed: 0 }),
            stamp: 0,
            on_disk: 0,
        }
    }

    /// `login` and `cart` conflict in these files, of which only the first ones are named.
    fn findings(files: &[&str], count: u32, blind: &[&str]) -> Findings {
        let conflict = Conflict { files: files.iter().map(|file| FileName(file.into())).collect(), count };
        Findings {
            project: ProjectId::new("pr_1"),
            base: "main".into(),
            looked_at: ["login", "cart", "docs"].map(id).to_vec(),
            clashes: vec![Clash { one: id("cart"), other: Some(id("login")), conflict, since: 0 }],
            blind: blind.iter().map(|name| Blind::new(id(name), "no git")).collect(),
        }
    }

    fn told(files: &[SharedFile]) -> Vec<(&str, usize)> {
        files.iter().map(|file| (file.path.to_str().unwrap(), file.by.len())).collect()
    }

    #[test]
    fn given_files_of_several_worktrees_when_laying_them_together_then_conflicts_and_shared_ones_come_first() {
        // Given
        let login = [file("a.rs", None), file("m.rs", None), file("z.rs", None)];
        let cart = [file("b10.rs", None), file("b9.rs", None), file("m.rs", None), file("z.rs", None)];

        // When
        let files =
            lay_files([(&id("login"), &login[..]), (&id("cart"), &cart[..])], Some(&findings(&["z.rs"], 1, &[])));

        // Then
        assert_eq!(told(&files), [("z.rs", 2), ("m.rs", 2), ("a.rs", 1), ("b9.rs", 1), ("b10.rs", 1)]);
        let conflict = Fit::Conflicts(vec![(id("login"), id("cart"))]);
        assert_eq!([&files[0].fit, &files[1].fit, &files[2].fit], [&conflict, &Fit::Fits, &Fit::Alone]);
    }

    #[rstest]
    #[case::nobody_has_looked("login", "cart", None)]
    #[case::not_all_files_are_named("login", "cart", Some(findings(&["other.rs"], 2, &[])))]
    #[case::one_could_not_be_looked_at("login", "docs", Some(findings(&["other.rs"], 1, &["docs"])))]
    #[case::one_is_new_since("login", "new", Some(findings(&["other.rs"], 1, &[])))]
    fn given_file_of_two_worktrees_when_not_everything_was_tried_then_it_is_unknown_whether_they_go_together(
        #[case] one: &str,
        #[case] other: &str,
        #[case] findings: Option<Findings>,
    ) {
        // Given
        let own = [file("m.rs", None)];

        // When
        let files = lay_files([(&id(one), &own[..]), (&id(other), &own[..])], findings.as_ref());

        // Then
        assert_eq!(files[0].fit, Fit::Unknown);
    }

    #[test]
    fn given_capped_owner_and_uncapped_peer_when_looking_at_its_file_then_both_views_keep_it_alone() {
        // Given
        let login = [file("a.rs", None)];
        let cart = [file("b.rs", None)];
        let capped: HashSet<_> = [id("login")].into_iter().collect();

        // When
        let full = lay_files_with_caps([(&id("login"), &login[..]), (&id("cart"), &cart[..])], None, &capped);
        let isolated =
            lay_files_isolated([(&id("login"), &login[..]), (&id("cart"), &cart[..])], None, &id("login"), &capped);
        let row = |files: &[SharedFile]| files.iter().find(|file| file.path == Path::new("a.rs")).unwrap().fit.clone();

        // Then
        assert_eq!((row(&full), row(&isolated)), (Fit::Alone, Fit::Alone));
    }

    #[test]
    fn given_capped_peer_when_the_visible_worktree_could_not_be_checked_then_full_overlap_is_unknown() {
        // Given
        let login = [file("z.rs", None)];
        let empty: [ChangedFile; 0] = [];
        let mut findings = findings(&["other.rs"], 1, &["login"]);
        findings.clashes.clear();
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let files =
            lay_files_with_caps([(&id("login"), &login[..]), (&id("cart"), &empty[..])], Some(&findings), &capped);

        // Then
        assert_eq!(files[0].fit, Fit::Unknown);
    }

    #[test]
    fn given_capped_peer_when_the_visible_worktree_could_not_be_checked_then_isolated_overlap_is_unknown() {
        // Given
        let login = [file("z.rs", None)];
        let empty: [ChangedFile; 0] = [];
        let mut findings = findings(&["other.rs"], 1, &["login"]);
        findings.clashes.clear();
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let files = lay_files_isolated(
            [(&id("login"), &login[..]), (&id("cart"), &empty[..])],
            Some(&findings),
            &id("login"),
            &capped,
        );

        // Then
        assert_eq!(files[0].fit, Fit::Unknown);
    }

    #[test]
    fn given_truncated_clash_when_other_worktree_does_not_touch_the_file_then_it_stays_alone() {
        // Given
        let login = [file("a.rs", None)];
        let cart = [file("b.rs", None)];
        let findings = findings(&["other.rs"], 51, &[]);

        // When
        let files = lay_files([(&id("login"), &login[..]), (&id("cart"), &cart[..])], Some(&findings));

        // Then
        assert_eq!(files.iter().map(|file| &file.fit).collect::<Vec<_>>(), [&Fit::Alone, &Fit::Alone]);
    }

    #[test]
    fn given_verified_capped_peer_when_another_row_is_shared_then_it_stays_fits_and_comes_first() {
        // Given
        let login = [file("a.rs", None), file("z.rs", None)];
        let cart = [file("b.rs", None), file("z.rs", None)];
        let docs = [file("d.rs", None)];
        let mut findings = findings(&["other.rs"], 1, &[]);
        findings.clashes.clear();
        findings.looked_at.push(id("docs"));
        let capped: HashSet<_> = [id("docs")].into_iter().collect();

        // When
        let files = lay_files_with_caps(
            [(&id("login"), &login[..]), (&id("cart"), &cart[..]), (&id("docs"), &docs[..])],
            Some(&findings),
            &capped,
        );

        // Then
        assert_eq!(files[0].path, Path::new("z.rs"));
        assert_eq!(files[0].fit, Fit::Fits);
        assert_eq!(told(&files)[1..], [("a.rs", 1), ("b.rs", 1), ("d.rs", 1)]);
    }

    #[test]
    fn given_hidden_capped_conflict_when_it_names_a_listed_row_then_full_view_reports_it() {
        // Given
        let a = [file("x.rs", None)];
        let b: [ChangedFile; 0] = [];
        let c = [file("x.rs", None)];
        let mut findings = findings(&["x.rs"], 1, &[]);
        findings.clashes = vec![Clash {
            one: id("login"),
            other: Some(id("cart")),
            conflict: Conflict { files: vec![FileName("x.rs".into())], count: 1 },
            since: 0,
        }];
        findings.looked_at = [id("login"), id("cart"), id("docs")].to_vec();
        let capped: HashSet<_> = [id("login"), id("cart")].into_iter().collect();

        // When
        let files = lay_files_with_caps(
            [(&id("login"), &a[..]), (&id("cart"), &b[..]), (&id("docs"), &c[..])],
            Some(&findings),
            &capped,
        );

        // Then
        assert_eq!(files[0].fit, Fit::Conflicts(vec![(id("login"), id("cart"))]));
    }

    #[test]
    fn given_capped_peer_with_one_conflict_file_shown_and_one_omitted_when_looking_at_another_then_it_is_unknown() {
        // Given
        let login = [file("z.rs", None), file("a.rs", None)];
        let cart = [file("a.rs", None)];
        let mut findings = findings(&["a.rs"], 2, &[]);
        findings.clashes = vec![Clash {
            one: id("login"),
            other: Some(id("cart")),
            conflict: Conflict { files: vec![FileName("a.rs".into()), FileName("b.rs".into())], count: 2 },
            since: 0,
        }];
        findings.looked_at = [id("login"), id("cart")].to_vec();
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let files =
            lay_files_with_caps([(&id("login"), &login[..]), (&id("cart"), &cart[..])], Some(&findings), &capped);

        // Then
        let row = files.iter().find(|file| file.path == Path::new("z.rs")).unwrap();
        assert_eq!(row.fit, Fit::Unknown);
    }

    #[test]
    fn given_truncated_conflict_between_capped_worktrees_when_a_third_lists_the_file_then_it_is_unknown() {
        // Given
        let login = [file("a.rs", None)];
        let cart = [file("b.rs", None)];
        let docs = [file("z.rs", None)];
        let mut findings = findings(&["other.rs"], 51, &[]);
        findings.clashes = vec![Clash {
            one: id("login"),
            other: Some(id("cart")),
            conflict: Conflict { files: vec![FileName("other.rs".into())], count: 51 },
            since: 0,
        }];
        findings.looked_at = [id("login"), id("cart"), id("docs")].to_vec();
        let capped: HashSet<_> = [id("login"), id("cart")].into_iter().collect();

        // When
        let files = lay_files_with_caps(
            [(&id("login"), &login[..]), (&id("cart"), &cart[..]), (&id("docs"), &docs[..])],
            Some(&findings),
            &capped,
        );

        // Then
        let row = files.iter().find(|file| file.path == Path::new("z.rs")).unwrap();
        assert_eq!(row.fit, Fit::Unknown);
    }

    #[rstest]
    #[case::between_two_hidden_ones("cart", Fit::Fits)]
    #[case::with_the_one_that_is_shown("docs", Fit::Unknown)]
    fn given_truncated_conflict_of_a_capped_worktree_when_isolating_a_third_then_only_its_own_conflicts_count(
        #[case] other: &str,
        #[case] expected: Fit,
    ) {
        // Given
        let login = [file("a.rs", None)];
        let cart = [file("b.rs", None)];
        let docs = [file("z.rs", None)];
        let mut findings = findings(&["other.rs"], 51, &[]);
        findings.clashes[0].one = id("login");
        findings.clashes[0].other = Some(id(other));
        findings.looked_at = [id("login"), id("cart"), id("docs")].to_vec();
        let capped: HashSet<_> = [id("login"), id("cart")].into_iter().collect();

        // When
        let files = lay_files_isolated(
            [(&id("login"), &login[..]), (&id("cart"), &cart[..]), (&id("docs"), &docs[..])],
            Some(&findings),
            &id("docs"),
            &capped,
        );

        // Then
        assert_eq!(files[0].fit, expected);
    }

    #[rstest]
    #[case::one_of_them_is_not_listed(&["a.rs"], Fit::Unknown)]
    #[case::all_of_them_are_listed(&["a.rs", "b.rs"], Fit::Fits)]
    fn given_conflict_in_two_files_of_a_capped_worktree_when_isolating_another_row_then_all_have_to_be_listed(
        #[case] listed: &[&str],
        #[case] expected: Fit,
    ) {
        // Given
        let login = [file("z.rs", None)];
        let cart: Vec<_> = listed.iter().map(|path| file(path, None)).collect();
        let findings = findings(&["a.rs", "b.rs"], 2, &[]);
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let files = lay_files_isolated(
            [(&id("login"), &login[..]), (&id("cart"), &cart[..])],
            Some(&findings),
            &id("login"),
            &capped,
        );

        // Then
        assert_eq!(files[0].fit, expected);
    }

    #[test]
    fn given_duplicate_hidden_entries_when_isolating_old_name_then_the_conflict_is_not_lost() {
        // Given
        let a = [file("old.rs", None)];
        let b = [file("new.rs", None), file("new.rs", Some("old.rs"))];
        let c = [file("new.rs", None)];
        let mut findings = findings(&["new.rs"], 1, &[]);
        findings.clashes = vec![Clash {
            one: id("login"),
            other: Some(id("docs")),
            conflict: Conflict { files: vec![FileName("new.rs".into())], count: 1 },
            since: 0,
        }];
        findings.looked_at = [id("login"), id("cart"), id("docs")].to_vec();
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let isolated = lay_files_isolated(
            [(&id("login"), &a[..]), (&id("cart"), &b[..]), (&id("docs"), &c[..])],
            Some(&findings),
            &id("login"),
            &capped,
        );

        // Then
        assert_eq!(isolated[0].fit, Fit::Conflicts(vec![(id("login"), id("docs"))]));
    }

    #[test]
    fn given_hidden_rename_bridge_when_isolating_old_name_then_the_conflict_is_not_lost() {
        // Given
        let a = [file("old.rs", None)];
        let b = [file("new.rs", Some("old.rs"))];
        let c = [file("new.rs", None)];
        let mut findings = findings(&["new.rs"], 1, &[]);
        findings.clashes = vec![Clash {
            one: id("login"),
            other: Some(id("docs")),
            conflict: Conflict { files: vec![FileName("new.rs".into())], count: 1 },
            since: 0,
        }];
        findings.looked_at = [id("login"), id("cart"), id("docs")].to_vec();
        let capped = HashSet::new();

        // When
        let layers = [(&id("login"), &a[..]), (&id("cart"), &b[..]), (&id("docs"), &c[..])];
        let full = lay_files_with_caps(layers, Some(&findings), &capped);
        let isolated = lay_files_isolated(layers, Some(&findings), &id("login"), &capped);

        // Then
        let expected = Fit::Conflicts(vec![(id("login"), id("docs"))]);
        assert_eq!((&full[0].fit, &isolated[0].fit), (&expected, &expected));
    }

    #[test]
    fn given_one_capped_worktree_and_a_clean_peer_when_looking_for_conflicts_then_the_row_stays_alone() {
        // Given
        let a = [file("z.rs", None)];
        let b: [ChangedFile; 0] = [];
        let capped: HashSet<_> = [id("login")].into_iter().collect();

        // When
        let files = lay_files_with_caps([(&id("login"), &a[..]), (&id("cart"), &b[..])], None, &capped);

        // Then
        assert_eq!(files[0].fit, Fit::Alone);
    }

    #[test]
    fn given_capped_peer_with_named_conflict_elsewhere_when_another_row_touches_nothing_then_it_is_not_unknown() {
        // Given
        let login = [file("z.rs", None)];
        let cart = [file("other.rs", None)];
        let mut findings = findings(&["other.rs"], 1, &[]);
        findings.clashes.clear();
        let clash = Clash {
            one: id("login"),
            other: Some(id("cart")),
            conflict: Conflict { files: vec![FileName("other.rs".into())], count: 1 },
            since: 0,
        };
        findings.clashes.push(clash);
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let full =
            lay_files_with_caps([(&id("login"), &login[..]), (&id("cart"), &cart[..])], Some(&findings), &capped);
        let isolated = lay_files_isolated(
            [(&id("login"), &login[..]), (&id("cart"), &cart[..])],
            Some(&findings),
            &id("login"),
            &capped,
        );
        let row = |files: &[SharedFile]| files.iter().find(|file| file.path == Path::new("z.rs")).unwrap().fit.clone();

        // Then
        assert_eq!((row(&full), row(&isolated)), (Fit::Fits, Fit::Fits));
    }

    #[test]
    fn given_verified_capped_peer_when_only_one_share_is_listed_then_both_fit_without_conflict() {
        // Given
        let login = [file("z.rs", None)];
        let empty: [ChangedFile; 0] = [];
        let mut findings = findings(&["other.rs"], 1, &[]);
        findings.clashes.clear();
        let capped: HashSet<_> = [id("cart")].into_iter().collect();

        // When
        let full =
            lay_files_with_caps([(&id("login"), &login[..]), (&id("cart"), &empty[..])], Some(&findings), &capped);
        let isolated = lay_files_isolated(
            [(&id("login"), &login[..]), (&id("cart"), &empty[..])],
            Some(&findings),
            &id("login"),
            &capped,
        );

        // Then
        assert_eq!((full[0].fit.clone(), isolated[0].fit.clone()), (Fit::Fits, Fit::Fits));
    }

    #[test]
    fn given_file_that_one_worktree_renamed_when_another_has_changed_it_then_it_is_one_file() {
        // Given
        let login = [file("new.rs", Some("old.rs"))];
        let cart = [file("old.rs", None)];

        // When
        let both =
            lay_files([(&id("login"), &login[..]), (&id("cart"), &cart[..])], Some(&findings(&["new.rs"], 1, &[])));
        let alone = lay_files([(&id("login"), &login[..])], None);

        // Then
        assert_eq!((told(&both), told(&alone)), (vec![("old.rs", 2)], vec![("new.rs", 1)]));
        assert_eq!(both[0].fit, Fit::Conflicts(vec![(id("login"), id("cart"))]));
    }

    #[rstest]
    #[case::moved_onto_a_new_one(vec![vec![("c.rs", Some("a.rs"))], vec![("c.rs", None)]], &[("c.rs", 2)])]
    #[case::moved_from_two_places(vec![vec![("c.rs", Some("a.rs"))], vec![("c.rs", Some("b.rs"))]], &[("c.rs", 2)])]
    #[case::one_that_holds_others_together(
        vec![vec![("c.rs", None), ("d.rs", None)], vec![("c.rs", Some("z.rs"))], vec![("d.rs", Some("z.rs"))]],
        &[("c.rs", 4)]
    )]
    #[case::two_of_one_worktree(
        vec![vec![("b.rs", Some("a.rs")), ("c.rs", Some("b.rs"))]],
        &[("b.rs", 1), ("c.rs", 1)]
    )]
    fn given_files_that_get_one_name_in_several_worktrees_when_laying_them_together_then_they_are_one(
        #[case] layers: Vec<Vec<(&str, Option<&str>)>>,
        #[case] expected: &[(&str, usize)],
    ) {
        // Given
        let names = ["login", "cart", "docs"].map(id);
        let own =
            |files: &Vec<(&str, Option<&str>)>| files.iter().map(|(path, old)| file(path, *old)).collect::<Vec<_>>();
        let layers: Vec<_> = layers.iter().map(own).collect();

        // When
        let found = findings(&["c.rs"], 1, &[]);
        let files = lay_files(names.iter().zip(layers.iter().map(|files| &files[..])), Some(&found));

        // Then
        assert_eq!(told(&files), expected);
        assert_eq!(matches!(files[0].fit, Fit::Conflicts(_)), layers.len() > 1);
        assert!(files[0].by.is_sorted_by_key(|share| names.iter().position(|name| *name == share.workspace)));
    }

    fn member(name: &str, of: &str, text: u64) -> Member {
        Member {
            name: name.into(),
            kind: MemberKind::Method,
            of: Some(of.into()),
            parameters: Some(vec![]),
            from: None,
            visibility: Visibility::Public,
            is_static: false,
            is_abstract: false,
            places: vec![Place { path: "a.rs".into(), first: 3, last: 4 }],
            text,
        }
    }

    fn class(id: &str, path: &str, members: Vec<Member>) -> Class {
        Class {
            id: id.into(),
            name: id.split('@').next().unwrap().into(),
            space: "shop".into(),
            kind: ClassKind::Class,
            places: vec![Place { path: path.into(), first: 1, last: 9 }],
            members,
            outside: vec![],
            outline: 1,
        }
    }

    fn uses(from: &str, to: &str) -> Relation {
        Relation { from: from.into(), to: to.into(), kind: RelationKind::Uses, amount: None, members: vec![] }
    }

    fn map(classes: Vec<Class>, relations: Vec<Relation>) -> ClassMap {
        ClassMap { classes, relations, unresolved: vec![] }
    }

    /// Each class with its change and the number of worktrees that changed it.
    fn seen(classes: &SharedClasses) -> Vec<(&str, Change, usize)> {
        classes.classes.iter().map(|class| (class.id.as_str(), class.change, class.by.len())).collect()
    }

    /// Each member with its change and the worktrees that did it.
    fn rows(class: &SharedClass) -> Vec<(String, Change, Vec<&str>)> {
        let row = |it: &SharedMember| (it.member.signature(), it.change);
        let by = class.members.iter().map(|it| it.by.iter().map(|share| share.workspace.as_str()).collect::<Vec<_>>());
        class.members.iter().map(row).zip(by).map(|((text, change), by)| (text, change, by)).collect()
    }

    #[test]
    fn given_class_that_two_worktrees_changed_when_laying_them_together_then_one_box_tells_who_did_what() {
        // Given
        let order = |members| class("Order", "a.rs", members);
        let old = map(vec![order(vec![member("pay", "Bill", 1), member("cancel", "int", 1)])], vec![]);
        let login = compare(
            &old,
            &map(
                vec![order(vec![member("pay", "Note", 2), member("cancel", "int", 1), member("refund", "int", 1)])],
                vec![],
            ),
        );
        let cart = compare(&old, &map(vec![order(vec![member("pay", "Bill", 3), member("refund", "int", 1)])], vec![]));

        // When
        let all = lay_classes([(&id("login"), &login), (&id("cart"), &cart)]);

        // Then
        assert_eq!(seen(&all), [("Order", Change::Changed, 2)]);
        let expected = [
            ("pay(): Note".to_owned(), Change::Changed, vec!["login"]),
            ("pay(): Bill".to_owned(), Change::Changed, vec!["cart"]),
            ("refund(): int".to_owned(), Change::Added, vec!["login", "cart"]),
            ("cancel(): int".to_owned(), Change::Removed, vec!["cart"]),
        ];
        assert_eq!(rows(&all.classes[0]), expected);
    }

    #[rstest]
    #[case::another_body(3, vec![vec!["login"], vec!["cart"]])]
    #[case::the_same_body(2, vec![vec!["login", "cart"]])]
    fn given_member_that_two_worktrees_changed_when_only_its_body_differs_then_it_is_not_told_as_the_same(
        #[case] text: u64,
        #[case] expected: Vec<Vec<&str>>,
    ) {
        // Given
        let order = |text| map(vec![class("Order", "a.rs", vec![member("pay", "int", text)])], vec![]);
        let (login, cart) = (compare(&order(1), &order(2)), compare(&order(1), &order(text)));

        // When
        let all = lay_classes([(&id("login"), &login), (&id("cart"), &cart)]);

        // Then
        let by: Vec<_> = rows(&all.classes[0]).into_iter().map(|(_, _, by)| by).collect();
        assert_eq!(by, expected);
    }

    #[rstest]
    #[case::moved_first(&[2, 1])]
    #[case::moved_last(&[1, 2])]
    #[case::both_moved(&[2, 2])]
    fn given_class_that_one_worktree_moved_when_another_changed_it_then_it_is_one_box(#[case] which: &[usize]) {
        // Given
        let order = |id: &str, space: &str, path: &str, text| {
            let of = Class { space: space.into(), ..class("Order", path, vec![member("pay", "int", text)]) };
            map(vec![Class { id: id.into(), ..of }], vec![])
        };
        let old = order("s/Order", "s", "s.py", 1);
        let new = [old.clone(), order("s/Order", "s", "s.py", 2), order("moved/Order", "moved", "moved.py", 1)];
        let changes: Vec<_> = which.iter().map(|at| compare(&old, &new[*at])).collect();

        // When
        let all = lay_classes([id("login"), id("cart")].iter().zip(&changes));

        // Then
        let of = |shared: &SharedClass| (shared.by.len(), shared.moved_from.clone(), shared.space.clone());
        assert_eq!(all.classes.iter().map(of).collect::<Vec<_>>(), [(2, Some("s".into()), "moved".into())]);
    }

    #[test]
    fn given_class_that_one_worktree_removed_and_another_changed_when_laying_them_together_then_both_are_told() {
        // Given
        let old = map(vec![class("Order", "a.rs", vec![member("pay", "int", 1)])], vec![]);
        let gone = compare(&old, &map(vec![], vec![]));
        let changed = compare(&old, &map(vec![class("Order", "a.rs", vec![member("pay", "int", 2)])], vec![]));

        // When
        let all = lay_classes([(&id("login"), &gone), (&id("cart"), &changed)]);

        // Then
        assert_eq!(seen(&all), [("Order", Change::Changed, 2)]);
        let by: Vec<_> = all.classes[0].by.iter().map(|share| share.change).collect();
        assert_eq!(by, [Change::Removed, Change::Changed]);
    }

    #[rstest]
    #[case::new_in_two_files("Order", "a.rs", "Order", "b.rs", &[("Order", Change::Added, 1), ("Order@b.rs", Change::Added, 1)])]
    #[case::new_in_one_file("Order", "a.rs", "Order@a.rs", "a.rs", &[("Order", Change::Added, 2)])]
    fn given_new_classes_of_one_name_when_laying_them_together_then_only_those_of_one_file_are_the_same(
        #[case] one: &str,
        #[case] one_file: &str,
        #[case] other: &str,
        #[case] other_file: &str,
        #[case] expected: &[(&str, Change, usize)],
    ) {
        // Given
        let new = |id, path| compare(&ClassMap::default(), &map(vec![class(id, path, vec![])], vec![]));

        // When
        let all = lay_classes([(&id("login"), &new(one, one_file)), (&id("cart"), &new(other, other_file))]);

        // Then
        assert_eq!(seen(&all), expected);
    }

    /// The types beside a file of JavaScript take the short id.
    fn order(types: Option<u64>, script: u64) -> ClassMap {
        let of = |id, path, text| class(id, path, vec![member("pay", "int", text)]);
        let script = of(if types.is_some() { "Order@order.js" } else { "Order" }, "order.js", script);
        map(types.map(|text| of("Order", "order.d.ts", text)).into_iter().chain([script]).collect(), vec![])
    }

    /// The file of each class with the worktrees that changed it.
    fn homes(classes: &SharedClasses) -> Vec<(String, Vec<&str>)> {
        let file = |class: &SharedClass| class.place.as_ref().unwrap().path.display().to_string();
        let by = |class: &'_ SharedClass| class.by.iter().map(|by| by.workspace.to_string()).collect::<Vec<_>>();
        let names = |all: Vec<String>| all.iter().map(|by| if by == "login" { "login" } else { "cart" }).collect();
        let mut homes: Vec<_> = classes.classes.iter().map(|class| (file(class), names(by(class)))).collect();
        homes.iter_mut().for_each(|(_, by): &mut (String, Vec<&str>)| by.sort_unstable());
        homes.sort();
        homes
    }

    #[rstest]
    #[case::new_types_and_a_change((None, 1), (Some(1), 2), (None, 3), &["login"], &["cart", "login"])]
    #[case::only_new_types((None, 1), (Some(1), 1), (None, 3), &["login"], &["cart"])]
    #[case::types_that_are_gone((Some(1), 1), (None, 2), (Some(2), 1), &["cart", "login"], &["login"])]
    fn given_two_files_with_a_class_of_one_name_when_laying_them_together_then_each_change_stays_in_its_file(
        #[case] old: (Option<u64>, u64),
        #[case] login: (Option<u64>, u64),
        #[case] cart: (Option<u64>, u64),
        #[case] types: &[&str],
        #[case] script: &[&str],
        #[values(false, true)] is_cart_first: bool,
    ) {
        // Given
        let [old, login, cart] = [old, login, cart].map(|(types, script)| order(types, script));
        let (login, cart) = (compare(&old, &login), compare(&old, &cart));
        let (login_id, cart_id) = (id("login"), id("cart"));
        let mut layers = [(&login_id, &login), (&cart_id, &cart)];
        layers.rotate_left(usize::from(is_cart_first));

        // When
        let all = lay_classes(layers);

        // Then
        let expected = [("order.d.ts".to_owned(), types.to_vec()), ("order.js".to_owned(), script.to_vec())];
        assert_eq!(homes(&all), expected);
    }

    /// Classes with the name `Order`: id, space, files, and what they do.
    fn orders(all: &[(&str, &str, &[&str], u64)]) -> ClassMap {
        let of = |(id, space, files, text): &(&str, &str, &[&str], u64)| Class {
            id: (*id).into(),
            name: "Order".into(),
            space: (*space).into(),
            places: files.iter().map(|file| Place { path: file.into(), first: 1, last: 9 }).collect(),
            ..class("Order", "", vec![member("pay", "int", *text)])
        };
        map(all.iter().map(of).collect(), vec![])
    }

    #[rstest]
    #[case::moved_away_from_another_of_its_name_in_the_file(
        [
            orders(&[("Shop/Order", "Shop", &["all.cs"], 1), ("Bill/Order", "Bill", &["all.cs"], 1)]),
            orders(&[("Shop/Order", "Shop", &["shop.cs"], 2), ("Bill/Order", "Bill", &["all.cs"], 2)]),
            orders(&[("Shop/Order", "Shop", &["all.cs"], 3), ("Bill/Order", "Bill", &["all.cs"], 1)]),
        ],
        &[("all.cs", "login"), ("shop.cs", "cart login")],
    )]
    #[case::moved_from_beside_its_types(
        [
            orders(&[("order/Order", "order", &["order.d.ts"], 1), ("order/Order@order.js", "order", &["order.js"], 1)]),
            orders(&[("order/Order", "order", &["order.d.ts"], 1), ("real/Order", "real", &["real.js"], 1)]),
            orders(&[("order/Order", "order", &["order.d.ts"], 2), ("order/Order@order.js", "order", &["order.js"], 2)]),
        ],
        &[("order.d.ts", "cart"), ("real.js", "cart login")],
    )]
    #[case::moved_from_beside_types_that_the_other_changed(
        [
            orders(&[("order/Order", "order", &["order.d.ts"], 1), ("order/Order@order.js", "order", &["order.js"], 1)]),
            orders(&[("order/Order", "order", &["order.d.ts"], 1), ("real/Order", "real", &["real.js"], 1)]),
            orders(&[("order/Order", "order", &["order.d.ts"], 2), ("order/Order@order.js", "order", &["order.js"], 1)]),
        ],
        &[("order.d.ts", "cart"), ("real.js", "login")],
    )]
    #[case::both_extended_in_one_file(
        [
            orders(&[("Order", "", &["a.swift", "more.swift"], 1), ("Order@b.swift", "", &["b.swift", "more.swift"], 1)]),
            orders(&[("Order", "", &["a.swift", "more.swift"], 2), ("Order@b.swift", "", &["b.swift", "more.swift"], 1)]),
            orders(&[("Order", "", &["a.swift", "more.swift"], 1), ("Order@b.swift", "", &["b.swift", "more.swift"], 2)]),
        ],
        &[("a.swift", "login"), ("b.swift", "cart")],
    )]
    #[case::new_one_that_is_extended_beside_the_old_one(
        [
            orders(&[("Order", "", &["b.swift", "more.swift"], 1)]),
            orders(&[("Order", "", &["b.swift", "more.swift"], 2)]),
            orders(&[("Order", "", &["a.swift", "more.swift"], 9), ("Order@b.swift", "", &["b.swift", "more.swift"], 2)]),
        ],
        &[("a.swift", "cart"), ("b.swift", "cart login")],
    )]
    #[case::new_one_beside_the_old_one_that_only_the_other_changed(
        [
            orders(&[("Order", "", &["b.swift", "more.swift"], 1)]),
            orders(&[("Order", "", &["b.swift", "more.swift"], 2)]),
            orders(&[("Order", "", &["a.swift", "more.swift"], 9), ("Order@b.swift", "", &["b.swift", "more.swift"], 1)]),
        ],
        &[("a.swift", "cart"), ("b.swift", "login")],
    )]
    #[case::new_one_where_the_other_moved_the_old_one(
        [
            orders(&[("Order", "", &["b.swift"], 1)]),
            orders(&[("Order", "", &["a.swift"], 2)]),
            orders(&[("Order", "", &["a.swift"], 9), ("Order@b.swift", "", &["b.swift"], 2)]),
        ],
        &[("a.swift", "cart"), ("a.swift", "cart login")],
    )]
    fn given_classes_of_one_name_when_laying_them_together_then_each_is_known_by_where_it_was(
        #[case] maps: [ClassMap; 3],
        #[case] expected: &[(&str, &str)],
        #[values(false, true)] is_cart_first: bool,
    ) {
        // Given
        let [old, login, cart] = maps;
        let (login, cart) = (compare(&old, &login), compare(&old, &cart));
        let (login_id, cart_id) = (id("login"), id("cart"));
        let mut layers = [(&login_id, &login), (&cart_id, &cart)];
        layers.rotate_left(usize::from(is_cart_first));

        // When
        let all = lay_classes(layers);

        // Then
        let homes = homes(&all);
        let homes: Vec<_> = homes.iter().map(|(file, by)| (file.as_str(), by.join(" "))).collect();
        let homes: Vec<_> = homes.iter().map(|(file, by)| (*file, by.as_str())).collect();
        assert_eq!(homes, expected);
    }

    #[rstest]
    fn given_worktrees_that_began_before_and_after_new_types_when_laying_them_together_then_each_file_has_its_own_box(
        #[values(300, 1)] most: usize,
        #[values(false, true)] is_cart_first: bool,
    ) {
        // Given
        let login = compare(&order(None, 1), &order(None, 2));
        let mut cart = compare(&order(Some(1), 1), &order(Some(2), 1));
        cart.limit(most);
        let (login_id, cart_id) = (id("login"), id("cart"));
        let mut layers = [(&login_id, &login), (&cart_id, &cart)];
        layers.rotate_left(usize::from(is_cart_first));

        // When
        let all = lay_classes(layers);

        // Then
        assert_eq!(homes(&all), [("order.d.ts".to_owned(), vec!["cart"]), ("order.js".to_owned(), vec!["login"])]);
    }

    #[rstest]
    fn given_new_types_next_to_a_change_when_a_worktree_from_before_them_changed_the_script_then_they_have_their_own_box(
        #[values(false, true)] is_cart_first: bool,
    ) {
        // Given
        let with_bill = |text| {
            let mut all = order(Some(1), 1);
            all.classes.push(class("Bill", "bill.ts", vec![member("sum", "int", text)]));
            all.relations.push(uses("Bill", "Order"));
            all
        };
        let login = compare(&order(None, 1), &order(None, 2));
        let cart = compare(&with_bill(1), &with_bill(2));
        let (login_id, cart_id) = (id("login"), id("cart"));
        let mut layers = [(&login_id, &login), (&cart_id, &cart)];
        layers.rotate_left(usize::from(is_cart_first));

        // When
        let all = lay_classes(layers);

        // Then
        let expected = [("bill.ts", vec!["cart"]), ("order.d.ts", vec![]), ("order.js", vec!["login"])];
        assert_eq!(homes(&all), expected.map(|(file, by)| (file.to_owned(), by)));
    }

    #[test]
    fn given_class_next_to_the_change_of_one_worktree_when_another_changed_it_then_it_is_a_change_of_that_one() {
        // Given
        let bill = |text| class("Bill", "b.rs", vec![member("sum", "int", text)]);
        let order = |text| class("Order", "a.rs", vec![member("pay", "int", text)]);
        let old = map(vec![order(1), bill(1)], vec![]);
        let login = compare(&old, &map(vec![order(2), bill(1)], vec![uses("Order", "Bill")]));
        let cart = compare(&old, &map(vec![order(1), bill(2)], vec![]));

        // When
        let all = lay_classes([(&id("login"), &login), (&id("cart"), &cart)]);

        // Then
        assert_eq!(seen(&all), [("Order", Change::Changed, 1), ("Bill", Change::Changed, 1)]);
        let line = &all.relations[0];
        assert_eq!((line.change, &line.by[..]), (Change::Added, &[id("login")][..]));
    }

    #[test]
    fn given_more_classes_than_fit_when_limiting_then_those_of_several_worktrees_stay_longest() {
        // Given
        let new = |names: &[&str], uses| {
            let classes = names.iter().map(|name| class(name, "a.rs", vec![])).collect();
            compare(&ClassMap::default(), &map(classes, uses))
        };
        let login = new(&["A", "B", "C"], vec![uses("A", "C"), uses("B", "C")]);
        let mut all = lay_classes([(&id("login"), &login), (&id("cart"), &new(&["C"], vec![]))]);

        // When
        let hidden = all.limit(2);

        // Then
        assert_eq!((hidden, seen(&all)), (1, vec![("C", Change::Added, 2), ("A", Change::Added, 1)]));
        assert_eq!(all.relations.len(), 1);
    }
}
