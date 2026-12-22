//! Throwaway repositories driven by the real git, isolated from the user's configuration.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use kw_app::ports::LiveSessions;
use kw_app::workspaces::{Ports, Workspaces};
use kw_core::id::WorkspaceId;
use kw_core::path::CanonicalPath;
use kw_core::removal::{Known, Working};
use kw_git::SystemGit;
use kw_host::{RandomIds, SystemClock, SystemFiles};
use kw_store::SqliteStore;

const ISOLATED: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
];

pub fn git_adapter() -> SystemGit {
    SystemGit::with_env(ISOLATED.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect())
}

/// Runs git and returns stdout. Panics on failure.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("GIT_")) {
        command.env_remove(key);
    }
    let output = command.current_dir(dir).envs(ISOLATED.iter().copied()).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Session count reported to the service, changeable from a test.
pub struct FakeSessions {
    count: Mutex<Known<u32>>,
    /// Runs when the service asks for the count, which it does right after inspecting the worktree.
    then: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl LiveSessions for FakeSessions {
    fn count_in(&self, _: &WorkspaceId, _: &CanonicalPath, _: bool) -> Known<Working> {
        if let Some(then) = self.then.lock().unwrap().take() {
            then();
        }
        match *self.count.lock().unwrap() {
            Known::Yes(terminals) => Known::Yes(Working { terminals, outside: 0 }),
            Known::Unknown => Known::Unknown,
        }
    }
}

pub struct World {
    dir: tempfile::TempDir,
    pub sessions: Arc<FakeSessions>,
}

impl World {
    pub fn new() -> Self {
        let sessions = Arc::new(FakeSessions { count: Mutex::new(Known::Yes(0)), then: Mutex::default() });
        Self { dir: tempfile::tempdir().unwrap(), sessions }
    }

    pub fn set_sessions(&self, count: Known<u32>) {
        *self.sessions.count.lock().unwrap() = count;
    }

    /// Something that happens between looking at a worktree and removing it.
    pub fn after_inspection(&self, then: impl FnOnce() + Send + 'static) {
        *self.sessions.then.lock().unwrap() = Some(Box::new(then));
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    /// A monorepo with one commit and `packages/web/src`.
    pub fn monorepo(&self, name: &str) -> PathBuf {
        let root = self.path(name);
        write(&root.join("packages/web/src/main.ts"), "one\n");
        write(&root.join(".gitignore"), "node_modules/\n.env\n");
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        root
    }

    pub fn service(&self) -> Workspaces {
        self.service_with(git_adapter())
    }

    pub fn service_with_write_limit(&self, limit: std::time::Duration) -> Workspaces {
        self.service_with(git_adapter().with_write_limit(limit))
    }

    fn service_with(&self, git: SystemGit) -> Workspaces {
        let ports = Ports {
            store: Arc::new(SqliteStore::open(&self.path("state.db")).unwrap()),
            git: Arc::new(git),
            files: Arc::new(SystemFiles),
            clock: Arc::new(SystemClock),
            ids: Arc::new(RandomIds),
            sessions: self.sessions.clone(),
        };
        Workspaces::open(ports, self.path("worktrees")).unwrap()
    }
}
