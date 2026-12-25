//! `kw check`

use std::time::Duration;

use clap::Subcommand;
use kw_app::api::{Reply, Request};
use kw_core::evidence::{Card, CheckPlan, Stage, Standing, USUAL_MINUTES};
use kw_core::id::WorkspaceId;

use crate::{App, Result};

const LOOK: Duration = Duration::from_millis(300);

#[derive(Subcommand)]
pub enum CheckCommand {
    /// Show what the last check of a worktree has shown, and whether its files are still the same.
    Show {
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        worktree: Option<String>,
    },
    /// Check a worktree now, in a terminal of its own.
    Run {
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        worktree: Option<String>,
        /// Also try the new tests with the old code, where they should fail.
        #[arg(long)]
        swap: bool,
        /// Do not wait for the end.
        #[arg(long)]
        no_wait: bool,
    },
    /// Choose the command that checks the worktrees of a project. It runs code of the repository in your account.
    Set {
        /// One line for your login shell, such as "cd packages/web && npm test". Runs at the top of the worktree.
        command: String,
        /// Defaults to the project of the current folder.
        #[arg(long)]
        project: Option<String>,
        /// Prepares a fresh copy of the repository for the old code, such as "npm ci".
        #[arg(long)]
        setup: Option<String>,
        /// Run it by itself when an agent has finished with other files than before.
        #[arg(long)]
        auto: bool,
        /// Always try the new tests with the old code, too.
        #[arg(long)]
        swap: bool,
        /// Stop it after this many minutes.
        #[arg(long, default_value_t = USUAL_MINUTES)]
        minutes: u32,
    },
    /// Forget the command.
    Unset {
        /// Defaults to the project of the current folder.
        project: Option<String>,
    },
}

fn told(card: &Card) -> String {
    let mut lines = Vec::new();
    match card.stage {
        Some(Stage::Waiting) => lines.push("waits for its turn".to_owned()),
        Some(Stage::Checking) => lines.push("is being checked".to_owned()),
        Some(Stage::Swapping) => lines.push("the new tests are being tried with the old code".to_owned()),
        None => {}
    }
    lines.extend(card.trouble.as_ref().map(|why| format!("the last check did not run: {why}")));
    if let Some(evidence) = &card.evidence {
        lines.push(format!("{}: {}", evidence.command, evidence.label()));
        lines.push(match card.standing {
            _ if evidence.was_disturbed => "out of date: files changed while it ran".to_owned(),
            Standing::Fresh => "up to date: the files are the ones that were checked".to_owned(),
            Standing::Stale => "out of date: files have changed since then".to_owned(),
            Standing::Unknown => "nobody could look whether the files are still the same".to_owned(),
        });
        lines.extend(evidence.swap.as_ref().map(kw_core::evidence::Swap::label));
        lines.extend(evidence.tests_label());
        lines.extend(evidence.session.as_ref().map(|session| format!("output: kw terminal read {session}")));
    }
    if lines.is_empty() {
        lines.push("not checked yet".to_owned());
    }
    lines.join("\n")
}

impl App {
    fn card(&mut self, request: &Request) -> Result<Card> {
        match self.ask(request)? {
            Reply::Check(card) => Ok(*card),
            _ => Err("unexpected answer".into()),
        }
    }

    /// False when it is not known that the files as they are now pass.
    pub fn check(&mut self, command: CheckCommand) -> Result<bool> {
        match command {
            CheckCommand::Show { worktree } => {
                let workspace = self.workspace(worktree.as_deref())?.id;
                let card = self.card(&Request::ShowCheck { workspace })?;
                self.show(&card, || told(&card))?;
                Ok(true)
            }
            CheckCommand::Run { worktree, swap, no_wait } => {
                let workspace = self.workspace(worktree.as_deref())?.id;
                let request = Request::RunCheck { workspace: workspace.clone(), swaps: swap.then_some(true) };
                let mut card = self.card(&request)?;
                if !no_wait {
                    card = self.checked(workspace)?;
                }
                self.show(&card, || told(&card))?;
                Ok(no_wait || card.is_proof())
            }
            CheckCommand::Set { command, project, setup, auto, swap, minutes } => {
                let project = self.project_or_current(project.as_deref())?;
                let plan = CheckPlan { project, command, setup, is_automatic: auto, swaps: swap, minutes };
                self.perform(&Request::SetCheck(plan)).map(|()| true)
            }
            CheckCommand::Unset { project } => {
                let project = self.project_or_current(project.as_deref())?;
                self.perform(&Request::UnsetCheck { project }).map(|()| true)
            }
        }
    }

    /// The card once nothing waits or runs for the worktree any more.
    fn checked(&mut self, workspace: WorkspaceId) -> Result<Card> {
        loop {
            let cards = self.state()?.checks;
            if !cards.iter().any(|card| card.workspace == workspace && card.stage.is_some()) {
                return self.card(&Request::ShowCheck { workspace });
            }
            std::thread::sleep(LOOK);
        }
    }
}
