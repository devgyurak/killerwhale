//! Backups of the settings, for the user only.

use kw_core::backup::{Origin, address};
use kw_core::project::ProjectKind;

use super::Engine;
use crate::api::{Caller, Failure, FailureKind, Reply, Request};

impl Engine {
    pub(super) fn answer_backup(&self, caller: &Caller, request: Request) -> Result<Reply, Failure> {
        // Whoever restores settings can turn anything on, and whoever chooses the repository gets to try passwords.
        self.check_user(caller, "back up or restore the settings")?;
        // What somebody has just saved with an editor counts.
        self.follow_settings();
        let (backups, preferences) = (&self.backups, &self.preferences);
        let done = match request {
            Request::BackUpSettings(ask) => backups.back_up(&ask, preferences),
            Request::StopBackups { forgets } => backups.stop(forgets),
            Request::ListBackups { repository, password } => {
                return backups.shelf(repository.as_deref(), &password, preferences).map(Box::new).map(Reply::Shelf);
            }
            Request::RestoreSettings { repository, password, backup } => {
                let done = backups.restore(repository.as_deref(), &password, &backup, preferences);
                self.keep_to_settings();
                done
            }
            Request::UndoRestore => {
                let done = backups.undo(preferences);
                self.keep_to_settings();
                done
            }
            Request::AskReaders { repository } => return backups.readers(&repository).map(Reply::Readers),
            Request::ListOrigins => {
                // Asking git takes a while, and others need the projects meanwhile.
                let projects = self.view().projects.clone();
                let found = projects.iter().filter(|project| project.kind == ProjectKind::Git).filter_map(|project| {
                    let remotes = self.git.remotes(&project.root).ok()?;
                    let origin = remotes.into_iter().find(|remote| remote.name == "origin")?;
                    Some(Origin { project: project.name.clone(), address: address(&origin.url).ok()? })
                });
                return Ok(Reply::Origins(found.collect()));
            }
            _ => Err(Failure::new(FailureKind::Invalid, "this request is not about backups")),
        };
        // Also after a failure: part of it may have happened.
        self.changes.announce();
        done.map(|()| Reply::Backup(Box::new(backups.view(preferences))))
    }

    /// Backs up what has changed, when the user wants that. Takes as long as the network does.
    pub fn follow_backups(&self) {
        let (backups, preferences) = (&self.backups, &self.preferences);
        if backups.follow(preferences) {
            self.changes.announce();
        }
    }
}
