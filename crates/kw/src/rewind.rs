//! `kw rewind`

use kw_app::api::{Reply, Request};
use kw_core::checkpoint::{Checkpoint, History};

use crate::agents::ago;
use crate::{App, Result};

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Keep {
    On,
    Off,
}

fn count(files: usize) -> String {
    if files == 1 { "1 file".to_owned() } else { format!("{files} files") }
}

fn line(checkpoint: &Checkpoint) -> String {
    let files = count(usize::try_from(checkpoint.files).unwrap_or(usize::MAX));
    format!("{:>4}  {:>4} ago  {}, {files}", checkpoint.number, ago(checkpoint.at), checkpoint.label())
}

fn told(history: &History) -> String {
    let lines: Vec<_> = history.checkpoints.iter().rev().map(line).collect();
    if lines.is_empty() { "no turn of an agent has been kept here yet".to_owned() } else { lines.join("\n") }
}

impl App {
    pub fn rewind(
        &mut self,
        to: Option<u32>,
        worktree: Option<&str>,
        dry_run: bool,
        is_sure: bool,
        keep: Option<Keep>,
    ) -> Result<()> {
        if let Some(keep) = keep {
            return self.perform(&Request::KeepTurns { is_on: matches!(keep, Keep::On) });
        }
        let workspace = self.workspace(worktree)?.id;
        let Some(to) = to else {
            let Reply::Turns(history) = self.ask(&Request::ShowTurns { workspace })? else {
                return Err("unexpected answer".into());
            };
            return self.show(&history, || told(&history));
        };
        let request =
            if dry_run { Request::PreviewRewind { workspace, to } } else { Request::Rewind { workspace, to, is_sure } };
        let Reply::Rewound { undo, files } = self.ask(&request)? else {
            return Err("unexpected answer".into());
        };
        self.show(&serde_json::json!({"undo": undo, "files": files}), || {
            let names = files.iter().map(|file| format!("    {}", file.0.display()));
            let first = match undo {
                None => format!("{} would be different", count(files.len())),
                Some(_) if files.is_empty() => "nothing was different".to_owned(),
                Some(undo) => format!("{} brought back; `kw rewind {undo}` undoes it", count(files.len())),
            };
            std::iter::once(first).chain(names).collect::<Vec<_>>().join("\n")
        })
    }
}
