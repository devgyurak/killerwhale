//! `sr`: controls Seiren from a shell, a script or an agent. Also contains the daemon.

mod agents;
mod attach;
mod changes;
mod check;
mod classes;
mod computer;
mod conflicts;
mod daemon;
mod hook;
mod ledger;
mod moving;
mod overlay;
mod rewind;
mod select;
mod settings;
mod team;

use std::error::Error;
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand, ValueEnum};
use kw_app::api::{Caller, NewSession, Reply, Request, State};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::id::{ProjectId, SessionId, WorkspaceId};
use kw_core::project::Workspace;
use kw_core::removal::{Blocker, RemovalMode};
use kw_core::session::{Session, SessionState};
use kw_ipc::{Client, ClientError, DataFolder, Endpoint};
use serde::Serialize;

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

/// A wait that ran out. Tells scripts that nothing failed and they may wait again.
const TIMED_OUT: u8 = 75;

#[derive(Parser)]
#[command(name = "sr", version, about = "Run and organize coding agents in git worktrees")]
struct Cli {
    /// Print JSON.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show projects, worktrees and terminals.
    Status,
    /// Repositories and folders you work in.
    #[command(subcommand)]
    Project(ProjectCommand),
    /// Worktrees of a project.
    #[command(subcommand)]
    Worktree(WorktreeCommand),
    /// Terminals kept by the daemon.
    #[command(subcommand)]
    Terminal(TerminalCommand),
    /// Show what has changed in a worktree.
    Changes {
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        worktree: Option<String>,
        /// All worktrees of the project together, each since it left the default branch.
        #[arg(long, conflicts_with_all = ["worktree", "since"])]
        all: bool,
        /// Also what is committed since the branch left this one. Defaults to the one it was made from.
        #[arg(long, value_name = "BRANCH")]
        since: Option<Option<String>>,
    },
    /// Bring the files of a worktree back to how they were before or after a turn of an agent.
    ///
    /// Without a number it lists the checkpoints. Only files go back: commits, what is staged, and the conversation of the
    /// agent stay as they are.
    Rewind {
        /// Number of the checkpoint to go back to.
        to: Option<u32>,
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        #[arg(long)]
        worktree: Option<String>,
        /// Only show which files would be different.
        #[arg(long)]
        dry_run: bool,
        /// Also when nobody can tell whether an agent is at work there.
        #[arg(long)]
        force: bool,
        /// Keep files at the turns of agents, or not. "off" deletes what there is.
        #[arg(long, value_name = "on|off", conflicts_with_all = ["to", "dry_run", "worktree"])]
        keep: Option<rewind::Keep>,
    },
    /// Run the tests of a worktree yourself instead of believing an agent, and show what came of it.
    #[command(subcommand)]
    Check(check::CheckCommand),
    /// Show which worktrees would conflict when they are merged, with what is not committed.
    Conflicts {
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        worktree: Option<String>,
        /// All of the project.
        #[arg(long, conflicts_with = "worktree")]
        all: bool,
        /// What is done without being asked, from now on.
        #[arg(long, value_enum, conflicts_with_all = ["worktree", "all"])]
        watch: Option<conflicts::Watch>,
    },
    /// Show in which order the worktrees of a project are merged with the least to solve. Merges nothing.
    MergeOrder {
        /// Defaults to the project of the current folder.
        project: Option<String>,
    },
    /// Show what the work of agents has cost, by worktree and by task of a run.
    ///
    /// The sums are what the tokens cost at the prices of the API. On a plan nobody has to pay that.
    Cost {
        /// Defaults to the project of the current folder.
        project: Option<String>,
        #[arg(long, conflicts_with = "project")]
        all: bool,
    },
    /// Show how the agents did in a project: first checks that have passed, and how much was changed after a review.
    Score {
        /// Defaults to the project of the current folder.
        project: Option<String>,
        #[arg(long, conflicts_with = "project")]
        all: bool,
    },
    /// Show what has changed class by class: members, and relations between classes.
    Classes {
        /// Id, branch, folder name or path. Defaults to the one of the current folder.
        worktree: Option<String>,
        /// All worktrees of the project together, each since it left the default branch.
        #[arg(long, conflicts_with_all = ["worktree", "since", "commit"])]
        all: bool,
        /// Also what is committed since the branch left this one. Defaults to the one it was made from.
        #[arg(long, value_name = "BRANCH")]
        since: Option<Option<String>>,
        /// Only what this commit changed.
        #[arg(long, conflicts_with = "since")]
        commit: Option<String>,
    },
    /// Answers one question about classes for the daemon.
    #[command(hide = true)]
    ReadClasses,
    /// Coding agents.
    #[command(subcommand)]
    Agent(agents::AgentCommand),
    /// Goals several agents work on together.
    #[command(subcommand)]
    Run(team::RunCommand),
    /// Pieces of a run.
    #[command(subcommand)]
    Task(team::TaskCommand),
    /// Agents that have a task.
    #[command(subcommand)]
    Worker(team::WorkerCommand),
    /// Messages between agents.
    #[command(subcommand)]
    Mail(team::MailCommand),
    /// For workers: ask your coordinator.
    Ask {
        /// `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        question: String,
        /// Wait for the answer, at most this many seconds. Exits with 75 when the time is up.
        #[arg(long, num_args = 0..=1, default_missing_value = "600")]
        wait: Option<u64>,
    },
    /// Questions for the user.
    #[command(subcommand)]
    Decision(team::DecisionCommand),
    /// Read and operate windows of other applications.
    Computer(computer::ComputerArgs),
    /// How agents work together with this program.
    Guide,
    /// Hooks in the settings of the agents, so that agents you start yourself report as well.
    #[command(subcommand)]
    Hooks(agents::HooksCommand),
    /// How much of your plans the agents have used.
    Limits {
        /// Ask the agents now.
        #[arg(long)]
        refresh: bool,
        /// Let agents go on by themselves when the limit that has stopped them is over, or not. That uses your plan, so it
        /// is off until you choose it.
        #[arg(long, value_name = "on|off", conflicts_with = "refresh")]
        resume: Option<rewind::Keep>,
    },
    /// Keep the computer from falling asleep. Without an argument, tells what is set.
    Awake { when: Option<When> },
    /// Encrypted backups of your settings in a git repository of yours.
    #[command(subcommand)]
    Settings(settings::SettingsCommand),
    /// The background process that owns the terminals.
    #[command(subcommand)]
    Daemon(DaemonCommand),
}

#[derive(Clone, Copy, ValueEnum)]
enum When {
    Off,
    /// While an agent works in one of our terminals.
    Agents,
    Always,
}

#[derive(Subcommand)]
enum ProjectCommand {
    /// Add the repository that contains a folder.
    Add {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Add a folder that is not a git repository.
        #[arg(long)]
        folder: bool,
    },
    List,
    /// Take a project off the list. Its files stay.
    Rm {
        project: String,
        /// Something that may be lost with it. Only unsaved text can be.
        #[arg(long, value_enum)]
        lose: Vec<Loss>,
    },
    /// Put a project under a name such as "work", together with others of that name.
    Group {
        project: String,
        /// Without a name it leaves its group.
        name: Option<String>,
    },
    /// Give a group another name. Without one, its projects are in no group any more.
    RenameGroup {
        group: String,
        name: Option<String>,
    },
    /// Read the worktrees from git again.
    Refresh {
        project: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Loss {
    Uncommitted,
    OrphanCommits,
    OperationInProgress,
    Submodules,
    HiddenChanges,
    IgnoredFiles,
    /// Text that was typed into the editor and not saved.
    UnsavedFiles,
    /// The folder is gone, and with it what git knew about its index.
    MissingFolder,
    /// Programs that work in the folder. Its terminals are ended.
    Running,
}

impl From<Loss> for Blocker {
    fn from(loss: Loss) -> Self {
        match loss {
            Loss::Uncommitted => Self::Uncommitted,
            Loss::OrphanCommits => Self::OrphanCommits,
            Loss::OperationInProgress => Self::OperationInProgress,
            Loss::Submodules => Self::Submodules,
            Loss::HiddenChanges => Self::HiddenChanges,
            Loss::IgnoredFiles => Self::IgnoredFiles,
            Loss::UnsavedFiles => Self::UnsavedFiles,
            Loss::MissingFolder => Self::MissingFolder,
            Loss::Running => Self::LiveSessions,
        }
    }
}

/// The options that accept these losses. Empty when one of them cannot be accepted.
fn how_to_confirm(blockers: &[Blocker]) -> String {
    let flag = |blocker: &Blocker| {
        let loss = Loss::value_variants().iter().find(|loss| Blocker::from(**loss) == *blocker)?;
        Some(format!(" --lose {}", loss.to_possible_value()?.get_name()))
    };
    let flags: Option<String> = blockers.iter().map(flag).collect();
    flags.map(|flags| format!("\nto remove it anyway, add{flags}")).unwrap_or_default()
}

#[derive(Subcommand)]
enum WorktreeCommand {
    List,
    /// The worktree that contains the current folder.
    Current,
    Create {
        name: String,
        /// Defaults to the project of the current folder.
        #[arg(long)]
        project: Option<String>,
        /// Commit or branch to start from. Defaults to the main branch of the remote.
        #[arg(long)]
        base: Option<String>,
        /// Fail when the name is taken instead of adding a number.
        #[arg(long)]
        exact: bool,
    },
    /// Remove a worktree. Keeps a copy that `restore` brings back, unless --delete is given.
    Rm {
        worktree: String,
        /// Delete for good.
        #[arg(long)]
        delete: bool,
        /// Accept losing this. Repeat for each.
        #[arg(long = "lose", value_enum)]
        lose: Vec<Loss>,
    },
    /// List removed worktrees that can come back.
    Archives,
    Restore {
        archive: String,
    },
}

#[derive(Subcommand)]
enum TerminalCommand {
    List,
    /// Start a terminal in the current folder, or in a worktree.
    Create {
        /// Id, branch, folder name or path of a worktree.
        #[arg(long)]
        worktree: Option<String>,
        /// Folder to start in, also below a worktree or outside of all of them.
        #[arg(long, conflicts_with = "worktree")]
        dir: Option<PathBuf>,
        #[arg(long)]
        name: Option<String>,
        /// Program and arguments. Defaults to your shell.
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Print the screen and scrollback as text.
    Read {
        terminal: String,
        /// Only the last lines.
        #[arg(long)]
        lines: Option<usize>,
    },
    /// Type text. Reads standard input when no text is given. In a terminal, --enter alone presses Enter.
    Send {
        terminal: String,
        text: Option<String>,
        /// Press Enter afterwards.
        #[arg(long)]
        enter: bool,
    },
    /// Wait until the program ends. Exits with 75 when the time is up.
    Wait {
        terminal: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    Attach {
        terminal: String,
    },
    /// End the program.
    Stop {
        terminal: String,
    },
    /// Run it again in its last folder.
    Restart {
        terminal: String,
    },
    Rename {
        terminal: String,
        name: String,
    },
    /// End the terminal and drop its record. Refused while something runs in it.
    Close {
        terminal: String,
        /// End what runs in it too.
        #[arg(long)]
        force: bool,
    },
    /// Drop the record of an ended terminal.
    Forget {
        terminal: String,
    },
}

#[derive(Subcommand)]
enum DaemonCommand {
    /// Run in the foreground.
    Run,
    /// Give the data folder its present name, for the window before it opens.
    #[command(hide = true)]
    Settle,
    Start,
    /// End the daemon. Refused while terminals run.
    Stop {
        /// End running terminals too.
        #[arg(long)]
        force: bool,
    },
    Restart {
        #[arg(long)]
        force: bool,
    },
    Status,
}

struct App {
    client: Client,
    json: bool,
}

fn caller() -> Caller {
    // The second one is all that a terminal of a daemon before 0.2.0 has.
    let told = ["SEIREN_SESSION", "KILLERWHALE_SESSION"].into_iter().filter_map(|name| std::env::var(name).ok());
    let session = told.into_iter().find(|id| !id.is_empty()).map(SessionId::new);
    Caller { session, cwd: std::env::current_dir().ok() }
}

/// Paths are relative to this process, not to the daemon.
fn absolute(path: PathBuf) -> Result<PathBuf> {
    Ok(std::path::absolute(path)?)
}

/// Writes to a closed pipe end quietly, as with `sr … | head`.
fn print(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn describe(state: &SessionState) -> String {
    match state {
        SessionState::Running => "running".into(),
        SessionState::Exited { code: Some(code), .. } => format!("exited {code}"),
        SessionState::Exited { code: None, .. } => "killed".into(),
        SessionState::Interrupted => "interrupted".into(),
    }
}

fn session_line(session: &Session) -> String {
    let program = session.command.first().map_or("shell", String::as_str);
    let name = session.name.as_deref().unwrap_or(if session.title.is_empty() { program } else { &session.title });
    format!("{}  {:<11}  {name}  {}", session.id, describe(&session.state), session.cwd.display())
}

fn workspace_line(workspace: &Workspace) -> String {
    let branch = workspace.branch.as_deref().unwrap_or("(detached)");
    let missing = if workspace.present { "" } else { "  (missing)" };
    format!("{}  {branch}  {}{missing}", workspace.id, workspace.path)
}

fn shown<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(value)?);
    }
    // Folder names and the like come from programs, and could otherwise control this terminal.
    Ok(text().replace(|c: char| c.is_control() && !matches!(c, '\n' | '\t'), "\u{fffd}"))
}

fn show<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> Result<()> {
    print(&shown(json, value, text)?);
    Ok(())
}

/// Same, but fails when nobody can have read it.
fn show_for_sure<T: Serialize>(json: bool, value: &T, text: impl FnOnce() -> String) -> Result<()> {
    let mut out = std::io::stdout();
    writeln!(out, "{}", shown(json, value, text)?)?;
    Ok(out.flush()?)
}

/// Names of projects are names of folders, so they have no slash.
fn is_folder(wanted: &str) -> bool {
    wanted.contains('/') || wanted.starts_with('.')
}

impl App {
    fn ask(&mut self, request: &Request) -> Result<Reply> {
        Ok(self.client.request(request)?)
    }

    fn state(&mut self) -> Result<State> {
        match self.ask(&Request::State)? {
            Reply::State(state) => Ok(*state),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }

    fn show<T: Serialize>(&self, value: &T, text: impl FnOnce() -> String) -> Result<()> {
        show(self.json, value, text)
    }

    /// Sends a request and prints the answer in words.
    /// Something may be lost with it, for which the user has to say so.
    fn perform_removal(&mut self, request: &Request) -> Result<()> {
        self.perform(request).map_err(|error| match error.downcast_ref() {
            Some(ClientError::Refused(failure)) if !self.json && !failure.blockers.is_empty() => {
                format!("{failure}{}", how_to_confirm(&failure.blockers)).into()
            }
            _ => error,
        })
    }

    fn perform(&mut self, request: &Request) -> Result<()> {
        let reply = self.ask(request)?;
        self.show(&reply, || match &reply {
            Reply::Project(project) => format!("{}  {}", project.id, project.root),
            Reply::Workspace(workspace) => workspace_line(workspace),
            Reply::Session(session) => session_line(session),
            Reply::Restored { workspace, missing } => {
                let lost = missing.as_ref().map(|dir| {
                    format!("\nfiles that only {} had are not back, because that folder is gone", dir.display())
                });
                format!("{}{}", workspace_line(workspace), lost.unwrap_or_default())
            }
            Reply::Removed { archive: Some(id), leftover, dropped, .. } => {
                let rest = leftover.as_ref().map(|dir| format!("\ncould not delete all of {}", dir.display()));
                let without =
                    if dropped.is_empty() { String::new() } else { format!(" without {}", dropped.join(", ")) };
                format!("removed; `sr worktree restore {id}` brings it back{without}{}", rest.unwrap_or_default())
            }
            Reply::Removed { leftover, branch, preserved, .. } => {
                let branch = branch.as_ref().map(|name| format!(" with its merged branch {name}")).unwrap_or_default();
                let rest = leftover.as_ref().map(|dir| format!("\ncould not delete all of {}", dir.display()));
                let kept = preserved.as_ref().map(|name| format!("; its commits are on the new branch {name}"));
                format!("removed{branch}{}{}", kept.unwrap_or_default(), rest.unwrap_or_default())
            }
            Reply::Text(text) => text.clone(),
            _ => "done".into(),
        })
    }

    /// The workspace a user names, or the one that contains the current folder.
    fn workspace(&mut self, wanted: Option<&str>) -> Result<Workspace> {
        let dir = match wanted {
            Some(name) if !select::is_path(name) => return Ok(select::workspace(&self.state()?, name)?.clone()),
            Some(path) => absolute(path.into())?,
            None => std::env::current_dir()?,
        };
        if wanted.is_some()
            && let Some(missing) = select::missing_at(&self.state()?, &dir)
        {
            return Ok(missing.clone());
        }
        match self.ask(&Request::Resolve { dir: dir.clone() })? {
            Reply::Owner(Some(workspace)) => Ok(workspace),
            _ => Err(format!("{} is in no known worktree; add it with `sr project add`", dir.display()).into()),
        }
    }

    /// Where a program starts, for `--worktree` and `--dir`.
    fn place(
        &mut self,
        worktree: Option<String>,
        dir: Option<PathBuf>,
    ) -> Result<(Option<PathBuf>, Option<WorkspaceId>)> {
        let workspace = worktree.as_deref().map(|wanted| self.workspace(Some(wanted))).transpose()?;
        let mut dir = dir.map(absolute).transpose()?;
        // A folder below the worktree is where to start. The worktree itself may have a start folder of its own.
        if let (None, Some(workspace), Some(wanted)) = (&dir, &workspace, worktree.filter(|w| select::is_path(w))) {
            let wanted = std::fs::canonicalize(absolute(wanted.into())?)?;
            dir = Some(wanted).filter(|wanted| wanted != workspace.path.as_path());
        }
        Ok((dir, workspace.map(|workspace| workspace.id)))
    }

    /// The project a user names, by its name, its id, or its own folder.
    fn project_itself(&mut self, wanted: &str) -> Result<ProjectId> {
        let state = self.state()?;
        let found = select::project(&state, wanted).map(|project| project.id.clone());
        match found {
            Err(why) if why.starts_with("no ") && is_folder(wanted) => {
                let project = select::project_at(&state, &absolute(wanted.into())?);
                Ok(project.map(|project| project.id.clone()).ok_or(why)?)
            }
            found => Ok(found?),
        }
    }

    /// The same, or the one a folder belongs to.
    pub(crate) fn project_named(&mut self, wanted: &str) -> Result<ProjectId> {
        let found = self.project_itself(wanted);
        let is_unknown = found.as_ref().is_err_and(|why| why.to_string().starts_with("no "));
        if !is_unknown || !is_folder(wanted) {
            return found;
        }
        let dir = absolute(wanted.into())?;
        // A mistyped folder does not exist, and is no reason to do something with the project around it.
        if dir.is_dir()
            && let Reply::Owner(Some(workspace)) = self.ask(&Request::Resolve { dir })?
        {
            return Ok(workspace.project);
        }
        found
    }

    fn session(&mut self, wanted: &str) -> Result<Session> {
        Ok(select::session(&self.state()?, wanted)?.clone())
    }

    fn status(&mut self) -> Result<()> {
        let state = self.state()?;
        self.show(&state, || {
            let mut lines = Vec::new();
            for project in &state.projects {
                lines.push(format!("{}  {}", project.name, project.root));
                for workspace in state.workspaces.iter().filter(|w| w.project == project.id) {
                    lines.push(format!("  {}", workspace_line(workspace)));
                    let own = state.sessions.iter().filter(|s| s.workspace.as_ref() == Some(&workspace.id));
                    lines.extend(own.map(|session| format!("    {}", session_line(session))));
                }
            }
            let stray: Vec<_> = state.sessions.iter().filter(|s| s.workspace.is_none()).collect();
            if !stray.is_empty() {
                lines.push("unregistered".into());
                lines.extend(stray.iter().map(|session| format!("    {}", session_line(session))));
            }
            if lines.is_empty() { "nothing here yet; start with `sr project add`".into() } else { lines.join("\n") }
        })
    }

    fn project(&mut self, command: ProjectCommand) -> Result<()> {
        match command {
            ProjectCommand::Add { path, folder } => {
                self.perform(&Request::AddProject { path: absolute(path)?, as_folder: folder, group: None })
            }
            ProjectCommand::List => {
                let projects = self.state()?.projects;
                let line = |p: &kw_core::project::Project| {
                    let group = p.group.as_ref().map(|group| format!("  ({group})")).unwrap_or_default();
                    format!("{}  {}  {}{}", p.id, p.name, p.root, group)
                };
                self.show(&projects, || projects.iter().map(line).collect::<Vec<_>>().join("\n"))
            }
            ProjectCommand::Rm { project, lose } => {
                // Somebody who names a folder in it may not expect that all of it goes.
                let project = self.project_itself(&project)?;
                let confirmed = lose.into_iter().map(Blocker::from).collect();
                self.perform_removal(&Request::ForgetProject { project, confirmed })
            }
            ProjectCommand::Group { project, name } => {
                let project = self.project_named(&project)?;
                self.perform(&Request::GroupProject { project, group: name })
            }
            ProjectCommand::RenameGroup { group, name } => {
                if !self.state()?.projects.iter().any(|p| p.group.as_ref() == Some(&group)) {
                    return Err(format!("no project is in a group called {group}").into());
                }
                self.perform(&Request::RenameGroup { from: group, to: name })
            }
            ProjectCommand::Refresh { project } => {
                let project = self.project_named(&project)?;
                self.perform(&Request::RefreshProject { project })
            }
        }
    }

    fn awake(&mut self, when: Option<When>) -> Result<()> {
        if let Some(when) = when {
            let mode = match when {
                When::Off => AwakeMode::Off,
                When::Agents => AwakeMode::Agents,
                When::Always => AwakeMode::Always,
            };
            return self.perform(&Request::StayAwake { mode });
        }
        let awake = self.state()?.awake;
        let mode = match awake.mode {
            AwakeMode::Off => "off",
            AwakeMode::Agents => "agents",
            AwakeMode::Always => "always",
        };
        let now = if awake.is_held { "kept awake" } else { "may sleep" };
        self.show(&awake, || format!("{mode}  ({now})"))
    }

    fn worktree(&mut self, command: WorktreeCommand) -> Result<()> {
        match command {
            WorktreeCommand::List => {
                let all = self.state()?.workspaces;
                self.show(&all, || all.iter().map(workspace_line).collect::<Vec<_>>().join("\n"))
            }
            WorktreeCommand::Current => {
                let workspace = self.workspace(None)?;
                self.show(&workspace, || workspace_line(&workspace))
            }
            WorktreeCommand::Create { name, project, base, exact } => {
                let project = match project {
                    Some(name) => self.project_named(&name)?,
                    None => self.workspace(None)?.project,
                };
                self.perform(&Request::CreateWorktree { project, name, base, exact })
            }
            WorktreeCommand::Rm { worktree, delete, lose } => {
                // Somebody may have moved worktrees, or switched branches, since the last look.
                let project = self.workspace(Some(&worktree))?.project;
                self.ask(&Request::RefreshProject { project })?;
                let Workspace { id: workspace, path, .. } = self.workspace(Some(&worktree))?;
                let path = path.as_path().to_path_buf();
                let mode = if delete { RemovalMode::Delete } else { RemovalMode::Archive };
                let confirmed = lose.into_iter().map(Blocker::from).collect();
                self.perform_removal(&Request::RemoveWorktree { workspace, path, mode, confirmed })
            }
            WorktreeCommand::Archives => {
                let archives = self.state()?.archives;
                let line = |a: &kw_core::archive::Archive| format!("{}  {}", a.id, a.workspace.path);
                self.show(&archives, || archives.iter().map(line).collect::<Vec<_>>().join("\n"))
            }
            WorktreeCommand::Restore { archive } => {
                self.perform(&Request::RestoreArchive { archive: kw_core::id::ArchiveId::new(archive) })
            }
        }
    }

    fn terminal(&mut self, command: TerminalCommand) -> Result<()> {
        let request = match command {
            TerminalCommand::List => {
                let sessions = self.state()?.sessions;
                return self.show(&sessions, || sessions.iter().map(session_line).collect::<Vec<_>>().join("\n"));
            }
            TerminalCommand::Create { worktree, dir, name, command } => {
                let (dir, workspace) = self.place(worktree, dir)?;
                Request::CreateSession(NewSession { dir, workspace, command, name, size: attach::window_size() })
            }
            TerminalCommand::Read { terminal, lines } => {
                let session = self.session(&terminal)?.id;
                let Reply::Text(text) = self.ask(&Request::ReadSession { session })? else {
                    return Err("unexpected answer".into());
                };
                let skip = lines.map_or(0, |wanted| text.lines().count().saturating_sub(wanted));
                let text = text.lines().skip(skip).collect::<Vec<_>>().join("\n");
                return self.show(&text, || text.clone());
            }
            TerminalCommand::Send { terminal, text, enter } => {
                let session = self.session(&terminal)?.id;
                let mut stdin = std::io::stdin();
                let only_enter = enter && text.is_none() && stdin.is_terminal();
                let text = match text {
                    Some(text) => text,
                    None if only_enter => String::new(),
                    None => {
                        let mut piped = String::new();
                        stdin.read_to_string(&mut piped)?;
                        piped
                    }
                };
                if text.is_empty() && !only_enter {
                    // An empty variable in a script would otherwise submit what somebody else has typed there.
                    return Err("nothing to send: the text is empty".into());
                }
                Request::WriteSession { session, text, submit: enter }
            }
            TerminalCommand::Stop { terminal } => Request::StopSession { session: self.session(&terminal)?.id },
            TerminalCommand::Restart { terminal } => {
                Request::RestartSession { session: self.session(&terminal)?.id, size: attach::window_size() }
            }
            TerminalCommand::Rename { terminal, name } => {
                Request::RenameSession { session: self.session(&terminal)?.id, name: Some(name) }
            }
            TerminalCommand::Close { terminal, force } => {
                Request::CloseSession { session: self.session(&terminal)?.id, force }
            }
            TerminalCommand::Forget { terminal } => Request::ForgetSession { session: self.session(&terminal)?.id },
            TerminalCommand::Wait { .. } | TerminalCommand::Attach { .. } => return Err("handled elsewhere".into()),
        };
        self.perform(&request)
    }

    fn attach(mut self, terminal: &str) -> Result<()> {
        let session = self.session(terminal)?.id;
        attach::run(self.client, session)
    }

    /// False when the time is up.
    fn wait(mut self, terminal: &str, timeout: Duration) -> Result<bool> {
        let id = self.session(terminal)?.id;
        let (sender, ended) = std::sync::mpsc::channel();
        let mut states = self.client.subscribe()?;
        std::thread::spawn(move || {
            loop {
                let next = states.recv().map_err(|e| e.to_string());
                let found = next.map(|state| state.sessions.into_iter().find(|session| session.id == id));
                let result = match found {
                    Ok(Some(session)) if session.is_running() => continue,
                    Ok(Some(session)) => Ok(session),
                    Ok(None) => Err("the terminal was removed".to_owned()),
                    Err(e) => Err(e),
                };
                // Nobody listens any more once the time is up.
                let _ = sender.send(result);
                return;
            }
        });
        let Ok(result) = ended.recv_timeout(timeout) else { return Ok(false) };
        let session = result?;
        if self.json {
            print(&serde_json::to_string_pretty(&session)?);
        } else {
            print(&session_line(&session));
        }
        Ok(true)
    }
}

fn stop_daemon(endpoint: &Endpoint, force: bool) -> Result<bool> {
    match Client::shut_down(endpoint, caller(), force) {
        Err(ClientError::NotRunning) => {
            // A client that only looks holds the lock for a moment.
            let until = Instant::now() + Duration::from_secs(1);
            while endpoint.is_held()? {
                if Instant::now() > until {
                    let pid = endpoint.owner().map_or_else(|| "unknown".into(), |pid| pid.to_string());
                    return Err(
                        format!("the daemon runs as process {pid}, but its socket is gone; end that process").into()
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            return Ok(false);
        }
        other => other?,
    }
    // The lock is free once the process is really gone. Longer than the daemon gives itself for its end.
    let until = Instant::now() + Duration::from_secs(30);
    while endpoint.is_held()? {
        if Instant::now() > until {
            return Err("the daemon did not end in time".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(true)
}

fn control_daemon(data: &DataFolder, command: &DaemonCommand, json: bool) -> Result<()> {
    let endpoint = &Endpoint::new(data.now());
    match command {
        DaemonCommand::Run => return daemon::run(&moving::settle(data)),
        DaemonCommand::Settle => {
            moving::settle(data);
            return Ok(());
        }
        DaemonCommand::Stop { force } => {
            print(if stop_daemon(endpoint, *force)? { "stopped" } else { "not running" });
            return Ok(());
        }
        DaemonCommand::Restart { force } => drop(stop_daemon(endpoint, *force)?),
        DaemonCommand::Start | DaemonCommand::Status => {}
    }
    let mut client = match Client::connect(endpoint, caller()) {
        Err(ClientError::NotRunning) if matches!(command, DaemonCommand::Status) => {
            print(if json { "null" } else { "not running" });
            return Ok(());
        }
        Err(ClientError::NotRunning) => daemon::start(data, &caller())?,
        other => other?,
    };
    let reply = client.request(&Request::Ping)?;
    let Reply::Pong { version, pid } = &reply else { return Err("unexpected answer".into()) };
    print(&if json {
        serde_json::to_string_pretty(&reply)?
    } else {
        format!("running, version {version}, process {pid}")
    });
    Ok(())
}

fn run(cli: Cli) -> Result<ExitCode> {
    if let Command::ReadClasses = &cli.command {
        classes::answer()?;
        return Ok(ExitCode::SUCCESS);
    }
    let data = DataFolder::of_user()?;
    if data.is_foreign() {
        let place = data.now().display().to_string();
        let help = "set SEIREN_HOME to a folder that Seiren can use";
        return Err(format!("{place} belongs to another program; {help}").into());
    }
    let endpoint = Endpoint::new(data.now());
    if let Command::Daemon(command) = &cli.command {
        control_daemon(&data, command, cli.json)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Hooks(command) = &cli.command {
        agents::hooks(*command, endpoint.home(), cli.json)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Guide = &cli.command {
        team::guide();
        return Ok(ExitCode::SUCCESS);
    }
    let client = match Client::connect(&endpoint, caller()) {
        Err(ClientError::NotRunning) => daemon::start(&data, &caller())?,
        other => other?,
    };
    let mut app = App { client, json: cli.json };
    // Only somebody who reads it here has been told. In a terminal of ours the window tells them.
    if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() && caller().session.is_none() {
        app.tell_about_hooks();
    }
    match cli.command {
        Command::Status | Command::Daemon(_) | Command::Hooks(_) | Command::Guide | Command::ReadClasses => {
            app.status()?
        }
        Command::Agent(command) => return app.agent(command),
        Command::Run(command) => app.run_command(command)?,
        Command::Task(command) => app.task_command(command)?,
        Command::Worker(command) => app.worker_command(command)?,
        Command::Mail(command) => return app.mail_command(command),
        Command::Ask { question, wait } => return app.ask_coordinator(question, wait),
        Command::Decision(command) => app.decision_command(command)?,
        Command::Computer(args) => return app.computer(args),
        Command::Limits { refresh, resume } => app.limits(refresh, resume)?,
        Command::Awake { when } => app.awake(when)?,
        Command::Settings(command) => app.settings(command)?,
        Command::Project(command) => app.project(command)?,
        Command::Worktree(command) => app.worktree(command)?,
        Command::Changes { all: true, .. } => app.changes_of_all()?,
        Command::Changes { worktree, since, .. } => app.changes(worktree.as_deref(), since)?,
        Command::Rewind { to, worktree, dry_run, force, keep } => {
            app.rewind(to, worktree.as_deref(), dry_run, force, keep)?
        }
        Command::Check(command) => {
            if !app.check(command)? {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Conflicts { worktree, all, watch } => app.conflicts(worktree.as_deref(), all, watch)?,
        Command::MergeOrder { project } => app.merge_order(project.as_deref())?,
        Command::Cost { project, all } => app.cost(project.as_deref(), all)?,
        Command::Score { project, all } => app.score(project.as_deref(), all)?,
        Command::Classes { all: true, .. } => app.classes_of_all()?,
        Command::Classes { worktree, since, commit, .. } => app.classes(worktree.as_deref(), since, commit)?,
        Command::Terminal(TerminalCommand::Attach { terminal }) => app.attach(&terminal)?,
        Command::Terminal(TerminalCommand::Wait { terminal, timeout }) => {
            if !app.wait(&terminal, Duration::from_secs(timeout))? {
                eprintln!("still running after {timeout} seconds");
                return Ok(ExitCode::from(TIMED_OUT));
            }
        }
        Command::Terminal(command) => app.terminal(command)?,
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    // Agents call these. A usage error would exit with 2, which some take for "stop what you are doing".
    let arguments: Vec<_> = std::env::args_os().skip(1).take(4).collect();
    match arguments.iter().map(|argument| argument.to_str().unwrap_or_default()).collect::<Vec<_>>()[..] {
        ["hook", kind, ref more @ ..] => {
            let agent = more.get(1).and_then(|pid| pid.parse().ok());
            hook::report(AgentKind::from_id(kind), more.first().copied(), agent);
            return ExitCode::SUCCESS;
        }
        ["hook"] => return ExitCode::SUCCESS,
        ["statusline", ..] => {
            hook::status_line();
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let cli = Cli::parse();
    let json = cli.json;
    run(cli).unwrap_or_else(|error| {
        if json && let Some(ClientError::Refused(failure)) = error.downcast_ref() {
            eprintln!("{}", serde_json::to_string(failure).unwrap_or_default());
        } else {
            eprintln!("kw: {error}");
        }
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn given_every_command_when_looking_for_our_own_processes_then_it_is_one_of_ours() {
        // Given
        let commands = Cli::command();

        // When
        let unknown: Vec<_> = commands
            .get_subcommands()
            .map(clap::Command::get_name)
            .filter(|name| !kw_core::session::COMMANDS.contains(name))
            .collect();

        // Then
        assert_eq!(unknown, Vec::<&str>::new());
    }
}
