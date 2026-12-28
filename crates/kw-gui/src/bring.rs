//! Files from other applications that are dropped into the file list.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Context, DragMoveEvent, ExternalPaths, Task};
use kw_app::api::{FileAnswer, FileAsk};
use kw_core::id::WorkspaceId;
use kw_core::path::one_line;

use crate::explorer::{Explorer, ExplorerSignal};
use crate::files::Files;

/// More at once are a mistake, as in Orca.
const MOST: usize = 256;
/// Reasons that are told when several cannot be copied.
const MOST_REASONS: usize = 3;
/// How long somebody stays above a closed folder before it opens.
const PATIENCE: Duration = Duration::from_millis(500);
/// Until the daemon is asked again to stop, because the copy may not have begun when it was asked.
const AGAIN: Duration = Duration::from_millis(500);

/// What is dragged here from another application, and what is copied since.
#[derive(Default)]
pub(crate) struct Bringing {
    /// The folder that would get it, and the row the pointer is on. Below all rows there is none.
    over: Option<(PathBuf, Option<usize>)>,
    opens: Option<Task<()>>,
    /// Which one of how many is copied now.
    progress: Option<(usize, usize)>,
    /// The workspace it goes to, until the user wants no more of it.
    into: Option<WorkspaceId>,
}

fn left_out(count: usize) -> Option<String> {
    (count > 0).then(|| {
        tn!(
            count,
            "Copied, but one link or other special file was left out",
            "Copied, but links and other special files were left out"
        )
    })
}

fn reasons(mut failed: Vec<String>) -> String {
    let more = failed.len().saturating_sub(MOST_REASONS);
    failed.truncate(MOST_REASONS);
    failed.extend((more > 0).then(|| t!("and {count} more", count = more)));
    failed.join("\n")
}

impl Explorer {
    /// The folder that gets what is dragged now.
    pub(crate) fn target(&self, cx: &Context<Self>) -> Option<&Path> {
        // A drag that has left the window tells nobody.
        self.bringing.over.as_ref().filter(|_| cx.has_active_drag()).map(|(folder, _)| folder.as_path())
    }

    pub fn is_bringing(&self) -> bool {
        self.bringing.progress.is_some()
    }

    /// What is said about the copying, and whether it can be stopped.
    pub(crate) fn progress(&self) -> Option<(String, bool)> {
        let can_stop = self.bringing.into.is_some();
        self.bringing.progress.map(|(at, all)| {
            let text = match (can_stop, all) {
                (false, _) => t!("Stopping\u{2026}").to_owned(),
                (true, 1) => t!("Copying\u{2026}").to_owned(),
                (true, _) => t!("Copying {at} of {all}\u{2026}", at = at, all = all),
            };
            (text, can_stop)
        })
    }

    /// Ends the copying. What is whole already stays.
    pub(crate) fn stop_bringing(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.bringing.into.take() else { return };
        cx.notify();
        cx.spawn(async move |explorer, cx| {
            loop {
                let asked = explorer.update(cx, |explorer, cx| {
                    let is_stopping = explorer.is_bringing() && explorer.bringing.into.is_none();
                    let ask = |files: &mut Files, cx: &mut Context<Files>| {
                        files.ask(workspace.clone(), FileAsk::StopBringing, cx)
                    };
                    is_stopping.then(|| explorer.files().update(cx, ask))
                });
                // The window may be gone.
                let Ok(Some(stop)) = asked else { return };
                if let Err(why) = stop.await {
                    // The same.
                    let _ = explorer.update(cx, |_, cx| cx.emit(ExplorerSignal::Failed(why)));
                    return;
                }
                cx.background_executor().timer(AGAIN).await;
            }
        })
        .detach();
    }

    fn hover(&mut self, over: Option<(PathBuf, Option<usize>)>, cx: &mut Context<Self>) {
        if self.bringing.over == over {
            return;
        }
        let closed = over.as_ref().filter(|(folder, _)| self.is_closed(folder)).map(|(folder, _)| folder.clone());
        self.bringing.over = over;
        self.bringing.opens = closed.map(|folder| {
            cx.spawn(async move |explorer, cx| {
                cx.background_executor().timer(PATIENCE).await;
                // The window may be gone.
                let _ = explorer.update(cx, |explorer, cx| {
                    if explorer.target(cx) == Some(&folder) {
                        explorer.open(&folder, cx);
                    }
                });
            })
        });
        cx.notify();
    }

    /// The pointer moves with files somewhere in the window. A row is asked after the ground below it.
    pub(crate) fn dragged_over_ground(&mut self, event: &DragMoveEvent<ExternalPaths>, cx: &mut Context<Self>) {
        if !event.bounds.contains(&event.event.position) {
            self.hover(None, cx);
        } else if self.bringing.over.as_ref().is_none_or(|(_, row)| row.is_none()) {
            self.hover(Some((PathBuf::new(), None)), cx);
        }
    }

    pub(crate) fn dragged_over_row(
        &mut self,
        at: usize,
        folder: &Path,
        event: &DragMoveEvent<ExternalPaths>,
        cx: &mut Context<Self>,
    ) {
        if event.bounds.contains(&event.event.position) {
            self.hover(Some((folder.to_path_buf(), Some(at))), cx);
        } else if self.bringing.over.as_ref().is_some_and(|(_, row)| *row == Some(at)) {
            self.hover(Some((PathBuf::new(), None)), cx);
        }
    }

    /// Copies them one after the other, and shows the first one.
    pub(crate) fn bring(&mut self, files: &ExternalPaths, folder: &Path, cx: &mut Context<Self>) {
        (self.bringing.over, self.bringing.opens) = (None, None);
        let Some(workspace) = self.shown().cloned() else { return };
        let (paths, folder) = (files.paths().to_vec(), folder.to_path_buf());
        if paths.is_empty() {
            return;
        }
        if self.bringing.progress.is_some() || paths.len() > MOST {
            let why = if paths.len() > MOST {
                t!("Nothing was copied: at most {most} files and folders can be dropped at once", most = MOST)
            } else {
                t!("Nothing was copied: others are still being copied").to_owned()
            };
            return cx.emit(ExplorerSignal::Failed(why));
        }
        self.bringing.progress = Some((1, paths.len()));
        self.bringing.into = Some(workspace.clone());
        cx.notify();
        cx.spawn(async move |explorer, cx| {
            let (mut first, mut failed, mut without) = (None, Vec::new(), 0);
            let all = paths.len();
            for (at, from) in paths.into_iter().enumerate() {
                let name = one_line(&from.file_name().unwrap_or_default().to_string_lossy());
                let ask = FileAsk::Bring { from, into: folder.clone() };
                let begun = explorer.update(cx, |explorer, cx| {
                    explorer.bringing.progress = Some((at + 1, all));
                    cx.notify();
                    explorer.files().update(cx, |files, cx| files.ask(workspace.clone(), ask, cx))
                });
                // The window is gone.
                let Ok(done) = begun else { return };
                let done = done.await;
                let is_stopped = explorer.read_with(cx, |own, _| own.bringing.into.is_none()).unwrap_or(true);
                match done {
                    Ok(FileAnswer::Brought { name, left_out }) => {
                        without += left_out;
                        first = first.or(Some(name.0));
                    }
                    Ok(_) => {}
                    Err(_) if is_stopped => {}
                    Err(why) => failed.push(t!("{name} was not copied: {why}", name = name, why = why)),
                }
                if is_stopped {
                    break;
                }
            }
            // The same.
            let _ = explorer.update(cx, |explorer, cx| {
                (explorer.bringing.progress, explorer.bringing.into) = (None, None);
                if let Some(first) = first.filter(|_| explorer.shown() == Some(&workspace)) {
                    explorer.reveal(&first, cx);
                }
                failed.extend(left_out(without));
                if !failed.is_empty() {
                    cx.emit(ExplorerSignal::Failed(reasons(failed)));
                }
                cx.notify();
            });
        })
        .detach();
    }
}
