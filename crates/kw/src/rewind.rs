//! `kw rewind`

use kw_app::api::{Reply, Request};
use kw_core::checkpoint::{Checkpoint, Effect, History, count};
use kw_core::path::{FileName, one_line};

use crate::agents::ago;
use crate::{App, Result};

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Keep {
    On,
    Off,
}

fn line(checkpoint: &Checkpoint) -> String {
    let files = count(usize::try_from(checkpoint.files).unwrap_or(usize::MAX));
    format!("{:>4}  {:>4} ago  {}, {files}", checkpoint.number, ago(checkpoint.at), checkpoint.label())
}

fn told(history: &History) -> String {
    let lines: Vec<_> = history.checkpoints.iter().rev().map(line).collect();
    let none = lines.is_empty().then(|| "no turn of an agent has been kept here yet".to_owned());
    let trouble = history.trouble.as_ref().map(|why| format!("the last turn could not be kept: {}", one_line(why)));
    trouble.into_iter().chain(none).chain(lines).collect::<Vec<_>>().join("\n")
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
        let Reply::Rewound { undo, files, gone, staying } = self.ask(&request)? else {
            return Err("unexpected answer".into());
        };
        let value = serde_json::json!({"undo": undo, "files": files, "gone": gone, "staying": staying});
        self.show(&value, || done(undo, &Effect::of(files, gone.as_deref()), &staying))
    }
}

fn done(undo: Option<u32>, effect: &Effect, staying: &[FileName]) -> String {
    let verb = if undo.is_some() { "" } else { "would be " };
    let counts: Vec<_> = effect.groups().map(|(what, files)| format!("{} {verb}{what}", count(files.len()))).collect();
    let first = match undo {
        _ if effect.is_empty() => "the files are like that already".to_owned(),
        None => counts.join(", "),
        Some(undo) => format!("{}; `kw rewind {undo}` undoes it", counts.join(", ")),
    };
    let large = (!staying.is_empty()).then_some(("too large to be kept, so they stay as they are", staying));
    let lists = effect.groups().chain(large).flat_map(|(what, files)| {
        std::iter::once(format!("{what}:")).chain(files.iter().map(|file| format!("    {}", file.shown())))
    });
    std::iter::once(first).chain(lists).collect::<Vec<_>>().join("\n")
}
