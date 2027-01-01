//! Puts the daemon together, runs it, and starts it for clients.

use std::error::Error;
use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kw_agents::{LoginShell, Programs, Theirs};
use kw_app::agents::AgentPorts;
use kw_app::api::{Caller, Reply, Request};
use kw_app::awake::Wakefulness;
use kw_app::backup::{BackupPorts, Backups};
use kw_app::changes::Changes;
use kw_app::checks::Checks;
use kw_app::chronicle::Chronicler;
use kw_app::comebacks::Comebacks;
use kw_app::engine::{Engine, Parts};
use kw_app::files::WorkFiles;
use kw_app::hook_word::Word;
use kw_app::ledger::Ledger;
use kw_app::ports::Clock;
use kw_app::radar::Radar;
use kw_app::rewinds::Rewinds;
use kw_app::sessions::{SessionPorts, Sessions};
use kw_app::settings::Preferences;
use kw_app::teams::{TeamPorts, Teams};
use kw_app::ui::Window;
use kw_app::working_trees::WorkingTrees;
use kw_app::workspaces::{Ports, Workspaces};
use kw_core::environment::{inherited, is_basic, is_for_git};
use kw_core::session::SessionState;
use kw_core::settings::FILE;
use kw_desktop::Helper;
use kw_git::{BackupRepository, GitHub, SystemGit};
use kw_host::{
    DiskTree, FileWatches, RandomIds, ScreenFiles, SystemClock, SystemFiles, SystemPower, SystemProcesses,
    missing_language,
};
use kw_ipc::{Client, ClientError, DataFolder, Endpoint, Lock};
use kw_store::{SqliteStore, TextFile};
use kw_term::PtyTerminals;
use kw_vault::{PasswordVault, SystemKeychain};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::classes::ClassProcess;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Another program that keeps the computer awake while it runs, for tests.
const AWAKE_WITH: &str = "AWAKE_WITH";
/// Another keychain than the one of the user, for tests: a file on macOS, or `none`.
const KEYCHAIN: &str = "KEYCHAIN";
/// How the names of our variables begin. The second one is of before 0.2.0 and goes with 0.3.0.
const BEGINNINGS: [&str; 2] = ["SEIREN_", "KILLERWHALE_"];
const START_TIMEOUT: Duration = Duration::from_secs(10);
/// How soon an agent the user started by hand is found.
const LOOK_INTERVAL: Duration = Duration::from_secs(2);
/// Folder in ours where merges are tried out.
const BENCH: &str = "bench";
/// How soon the files are kept after a turn has begun or ended. An agent thinks longer than that before its first edit.
const TURN_INTERVAL: Duration = Duration::from_millis(300);
/// How soon a check begins that somebody asks for.
const CHECK_INTERVAL: Duration = Duration::from_millis(300);
/// How soon a resting agent hears about its mail.
const MAIL_INTERVAL: Duration = Duration::from_secs(1);
/// A new daemon looks at all worktrees before it answers. One that fails is noticed at once.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
const CHECKPOINT_INTERVAL: Duration = Duration::from_secs(30);
/// Longer than the grace period of a terminal, so that killed programs are recorded too.
const END_TIMEOUT: Duration = Duration::from_secs(5);

/// For a worktree that is being archived. Stopping in between loses nothing, but leaves folders to clean up.
const SETTLE_TIMEOUT: Duration = Duration::from_secs(8);

/// One of our variables, without the beginning of its name.
pub fn variable(name: &str) -> Option<String> {
    let mut values = BEGINNINGS.iter().filter_map(|beginning| std::env::var(format!("{beginning}{name}")).ok());
    values.find(|value| !value.is_empty())
}

/// `SEIREN_HOME`, or `~/.seiren`, which is `~/.killerwhale` until it could be moved.
pub fn home() -> Result<PathBuf, String> {
    Ok(DataFolder::of_user()?.now())
}

fn build(endpoint: &Endpoint) -> Result<Arc<Engine>, Box<dyn Error>> {
    let home = endpoint.home();
    let store = Arc::new(SqliteStore::open(&home.join("state.db"))?);
    // Before anybody else writes into it.
    let hook_word = Word::open(store.clone(), kw_agents::were_added(home))?;
    let (files, changes) = (Arc::new(SystemFiles), Arc::new(Changes::default()));
    // Hooks and agents call this program by path: the shell may not have it on its PATH.
    let cli = std::env::current_exe()?.to_string_lossy().into_owned();
    let env = vec![
        ("SEIREN_HOME".into(), home.to_string_lossy().into_owned()),
        ("SEIREN_CLI".into(), cli.clone()),
        // For scripts of the user. It goes with 0.3.0. The old name of the folder is not told: somebody who sets it in a
        // terminal means another folder, and that has to be noticed.
        ("KILLERWHALE_CLI".into(), cli),
    ];
    let ports = SessionPorts {
        store: store.clone(),
        screens: Arc::new(ScreenFiles::new(home.join("screens"))),
        terminals: Arc::new(PtyTerminals),
        clock: Arc::new(SystemClock),
        ids: Arc::new(RandomIds),
        processes: Arc::new(SystemProcesses),
        files: Arc::new(SystemFiles),
    };
    let agents = AgentPorts {
        store: store.clone(),
        clock: Arc::new(SystemClock),
        ids: Arc::new(RandomIds),
        processes: Arc::new(SystemProcesses),
    };
    let sessions = Arc::new(Sessions::open(ports, agents, changes.clone(), env)?);
    let team_ports = TeamPorts { store: store.clone(), clock: Arc::new(SystemClock), ids: Arc::new(RandomIds) };
    let teams = Teams::open(team_ports, changes.clone(), &sessions)?;
    let window = Arc::new(Window::open(store.clone()));
    let preferences = Preferences::open(Arc::new(TextFile::new(home.join(FILE))), store.as_ref());
    let awake = Wakefulness::new(Arc::new(SystemPower::or_with(variable(AWAKE_WITH))));
    let git = Arc::new(SystemGit::default().with_bench(home.join(BENCH)));
    let github = Arc::new(GitHub::new(|| LoginShell::of_user().variables()));
    let backups = Backups::open(BackupPorts {
        store: store.clone(),
        clock: Arc::new(SystemClock),
        vault: Arc::new(PasswordVault::default()),
        keychain: Arc::new(SystemKeychain::new(home, DataFolder::before, variable(KEYCHAIN).as_deref())),
        place: Arc::new(BackupRepository::new(SystemGit::default(), home.join("backup.git"))),
        audience: github.clone(),
        computer: rustix::system::uname().nodename().to_string_lossy().into_owned(),
        system: std::env::consts::OS.to_owned(),
    })?;
    let working_trees = WorkingTrees::new(git.clone(), github, Arc::new(ClassProcess::new(std::env::current_exe()?)));
    let radar = Radar::new(git.clone());
    let checks = Checks::open(git.clone(), store.clone());
    let comebacks = Comebacks::default();
    let ledger = Ledger::open(store.clone());
    let chronicler = Chronicler::open(store.clone(), SystemClock.now())?;
    let rewinds = Rewinds::open(git.clone(), store.clone(), home.join("checkpoints"));
    let work_files = WorkFiles::new(Arc::new(DiskTree::default()), git.clone());
    let watches = Arc::new(FileWatches::new());
    let programs = Arc::new(Programs {
        // By one name, however it was started.
        cli: std::env::current_exe().and_then(|own| own.canonicalize().or(Ok(own)))?,
        home: home.to_path_buf(),
        // With no home nobody has a usual one, and this is never the same.
        usual: std::env::home_dir().map(|home| DataFolder::new(home, None).now()).unwrap_or_default(),
        shell: LoginShell::of_user(),
        theirs: Theirs::default(),
    });
    let ports = Ports {
        store,
        git: git.clone(),
        files: files.clone(),
        clock: Arc::new(SystemClock),
        ids: Arc::new(RandomIds),
        sessions: sessions.clone(),
        unsaved: window.clone(),
    };
    let workspaces = Workspaces::open(ports, home.join("worktrees"))?;
    let helper = std::env::current_exe()?.canonicalize()?.with_file_name("kw-computer");
    let computer = Arc::new(Helper::new(helper, home.join("computer")));
    let version = VERSION.into();
    Ok(Arc::new(Engine::new(Parts {
        workspaces,
        sessions,
        teams,
        window,
        preferences,
        backups,
        hook_word,
        awake,
        files,
        git,
        working_trees,
        work_files,
        radar,
        checks,
        rewinds,
        comebacks,
        ledger,
        chronicler,
        programs,
        computer,
        changes,
        watches,
        version,
    })))
}

/// Ends every terminal in an orderly way and leaves.
fn end(engine: &Engine, home: &Path) -> ! {
    let sessions = engine.sessions();
    // Never refused when forced.
    let _ = sessions.shut(true);
    sessions.checkpoint();
    for session in sessions.all().iter().filter(|session| session.state == SessionState::Running) {
        let _ = sessions.stop(&session.id);
    }
    let until = Instant::now() + END_TIMEOUT;
    while sessions.running() > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    kw_term::wait_for_terminations(END_TIMEOUT);
    engine.settle(SETTLE_TIMEOUT);
    // Copies of files of the user. What is still being written there goes at the next start.
    SystemGit::default().with_bench(home.join(BENCH)).clear_bench();
    std::process::exit(0);
}

/// The lock can be taken for a moment by a client that checks for a daemon, or by one that is still starting or ending.
fn own(endpoint: &Endpoint) -> Result<Lock, Box<dyn Error>> {
    let until = Instant::now() + START_TIMEOUT;
    loop {
        if let Some(lock) = endpoint.lock()? {
            return Ok(lock);
        }
        let running = !matches!(Client::connect(endpoint, Caller::default()), Err(ClientError::NotRunning));
        if running || Instant::now() >= until {
            return Err("a daemon is already running for this folder".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn run(home: &Path) -> Result<(), Box<dyn Error>> {
    // Leaves the terminal and session of whoever started us. Fails when we already lead a session, which is as good.
    let _ = rustix::process::setsid();
    let endpoint = Endpoint::new(home);
    let lock = own(&endpoint)?;
    let engine = build(&endpoint)?;
    let listener = endpoint.listen(&lock)?;

    let mut signals = Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    let (ending, place) = (engine.clone(), home.to_path_buf());
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            end(&ending, &place);
        }
    });
    let saving = engine.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(CHECKPOINT_INTERVAL);
            saving.sessions().checkpoint();
        }
    });
    let looking = engine.clone();
    std::thread::spawn(move || {
        loop {
            looking.tick();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let telling = engine.clone();
    std::thread::spawn(move || {
        loop {
            telling.deliver_mail();
            std::thread::sleep(MAIL_INTERVAL);
        }
    });
    let checking = engine.clone();
    std::thread::spawn(move || {
        loop {
            if !checking.work_on_checks() {
                std::thread::sleep(CHECK_INTERVAL);
            }
        }
    });
    let watching = engine.clone();
    std::thread::spawn(move || {
        let since = watching.sessions().agents().now();
        loop {
            watching.follow_checks(since);
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let turning = engine.clone();
    std::thread::spawn(move || {
        let since = turning.sessions().agents().now();
        loop {
            turning.follow_turns(since);
            std::thread::sleep(TURN_INTERVAL);
        }
    });
    let hooking = engine.clone();
    std::thread::spawn(move || {
        loop {
            hooking.follow_hooks();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let counting = engine.clone();
    std::thread::spawn(move || {
        loop {
            counting.follow_costs();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let merging = engine.clone();
    std::thread::spawn(move || {
        loop {
            merging.follow_conflicts();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let asking = engine.clone();
    std::thread::spawn(move || {
        loop {
            asking.follow_limits();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let telling = engine.clone();
    std::thread::spawn(move || {
        loop {
            telling.follow_comebacks();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let keeping = engine.clone();
    std::thread::spawn(move || {
        loop {
            keeping.follow_backups();
            std::thread::sleep(LOOK_INTERVAL);
        }
    });
    let (ending, place) = (engine.clone(), home.to_path_buf());
    let shutdown: Arc<dyn Fn() + Send + Sync> = Arc::new(move || end(&ending, &place));
    kw_ipc::serve(&listener, &engine, VERSION, &shutdown);
    Ok(())
}

/// Whoever started this program may have left files or locks open for it. The daemon would hold them for days.
#[allow(unsafe_code, reason = "marking inherited descriptors, which no Rust value owns")]
fn keep_descriptors() -> std::io::Result<()> {
    let open: Vec<_> = std::fs::read_dir("/dev/fd")?.flatten().collect();
    for number in open.iter().filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok()).filter(|n| *n > 2) {
        // SAFETY: The call takes a plain number and touches no memory. If it was closed since it was listed, the call fails
        // without an effect. If it was opened again, the flag is one every file of a Rust program has.
        unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok(())
}

/// Starts a daemon that outlives this process, and waits until it answers. No daemon runs, so its folder can be moved.
pub fn start(data: &DataFolder, caller: &Caller) -> Result<Client, Box<dyn Error>> {
    let endpoint = &Endpoint::new(crate::moving::settle(data));
    endpoint.prepare()?;
    let log = endpoint.home().join("daemon.log");
    let output = File::options().create(true).append(true).mode(0o600).open(&log)?;
    keep_descriptors()?;
    let mut child = Command::new(std::env::current_exe()?)
        .arg0(kw_core::session::DAEMON)
        .args(["daemon", "run"])
        // git and its hooks inherit this, and must not see the session of an agent or of Orca that started us.
        .env_clear()
        .envs(inherited(std::env::vars_os(), |name| {
            let own = BEGINNINGS.iter().find_map(|beginning| name.strip_prefix(beginning));
            is_basic(name) || is_for_git(name) || own.is_some_and(|own| own == AWAKE_WITH || own == KEYCHAIN)
        }))
        .envs(missing_language().map(|language| ("LANG", language)))
        .env("SEIREN_HOME", endpoint.home())
        // Staying in the caller's folder would keep it from being removed.
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let until = Instant::now() + ANSWER_TIMEOUT;
    loop {
        match Client::connect(endpoint, caller.clone()) {
            Err(ClientError::NotRunning) if Instant::now() < until => {}
            other => {
                let mut client = other?;
                let is_late = Instant::now() >= until;
                // Another client may have been faster. Our daemon then gives way at once; without waiting for that it
                // could still take over after the other one was stopped. If the other one stops now, ours does take over.
                match client.request(&Request::Ping) {
                    Ok(Reply::Pong { pid, .. }) if pid == child.id() => {
                        // Otherwise it would stay as a zombie when it ends before us.
                        std::thread::spawn(move || child.wait());
                        return Ok(client);
                    }
                    Ok(_) if is_late || child.try_wait()?.is_some() => return Ok(client),
                    Err(e) if is_late => return Err(e.into()),
                    _ => {}
                }
            }
        }
        if let Some(status) = child.try_wait()?
            && !status.success()
            && matches!(Client::connect(endpoint, caller.clone()), Err(ClientError::NotRunning))
        {
            return Err(format!("the daemon ended while starting; see {}", log.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
