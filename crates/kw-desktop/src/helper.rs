//! The process that reads and operates windows, and how the daemon talks to it: one JSON value per line, questions on
//! its input and answers on its output.

use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use kw_app::computer::{Computer, Desktop};
use kw_app::ports::{Clock, ComputerUse, Ids};
use kw_core::computer::{Answer, Ask, Code, Refusal};
use serde::{Deserialize, Serialize};

/// For one question. Applications that hang are given up much earlier.
const PATIENCE: Duration = Duration::from_secs(60);
/// The process ends after this time without a question, and with it all it has read of windows.
const IDLE: Duration = Duration::from_secs(150);
/// Before that, another one is started, so that no question reaches one that is just ending.
const STALE: Duration = Duration::from_secs(140);
/// A tree has at most 1200 elements.
const MOST_ANSWER: u64 = 64 * 1024 * 1024;
/// How long pictures are kept.
const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Serialize, Deserialize)]
struct Question<A> {
    scope: String,
    ask: A,
}

struct Running {
    child: Child,
    /// The process ends when this does.
    questions: Sender<Vec<u8>>,
    answers: Receiver<Vec<u8>>,
    used: Instant,
}

/// Starts the process when it is needed, and again after it was ended.
pub struct Helper {
    program: PathBuf,
    folder: PathBuf,
    patience: Duration,
    /// One question at a time: there is only one screen, pointer, and keyboard.
    running: Mutex<Option<Running>>,
}

impl Running {
    fn start(program: &Path, folder: &Path) -> std::io::Result<Self> {
        let mut command = Command::new(program);
        command.arg(folder).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0);
        let mut child = command.spawn()?;
        let (Some(mut input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(std::io::Error::other("no pipes to the process"));
        };
        // Both threads end with the process. Neither may keep a question waiting longer than its time.
        let (questions, asked) = channel::<Vec<u8>>();
        std::thread::spawn(move || asked.iter().all(|question| input.write_all(&question).is_ok()));
        let (told, answers) = channel();
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let mut line = Vec::new();
                let read = output.by_ref().take(MOST_ANSWER).read_until(b'\n', &mut line);
                if read.is_err() || line.last() != Some(&b'\n') || told.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, questions, answers, used: Instant::now() })
    }

    fn is_usable(&mut self) -> bool {
        self.used.elapsed() < STALE && matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // It has nothing to save, and may hang together with what it has started. One that has ended leaves its number to
        // others.
        if matches!(self.child.try_wait(), Ok(None))
            && let Some(group) = i32::try_from(self.child.id()).ok().and_then(rustix::process::Pid::from_raw)
        {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Helper {
    #[must_use]
    pub fn new(program: PathBuf, folder: PathBuf) -> Self {
        Self::with_patience(program, folder, PATIENCE)
    }

    #[must_use]
    pub fn with_patience(program: PathBuf, folder: PathBuf, patience: Duration) -> Self {
        Self { program, folder, patience, running: Mutex::new(None) }
    }
}

/// Could the question have changed something?
fn may_act(ask: &Ask) -> bool {
    matches!(ask, Ask::Act { .. } | Ask::Launch { .. })
}

impl ComputerUse for Helper {
    fn ask(&self, scope: &str, ask: &Ask) -> Result<Answer, Refusal> {
        let failed = |why: String| Refusal::new(Code::AccessibilityError, why);
        let mut question =
            serde_json::to_vec(&Question { scope: scope.to_owned(), ask }).map_err(|e| failed(e.to_string()))?;
        question.push(b'\n');
        let mut slot = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        let usable = slot.take().and_then(|mut running| running.is_usable().then_some(running));
        let mut running = match usable {
            Some(running) => running,
            None => Running::start(&self.program, &self.folder).map_err(|e| {
                let message = format!("computer use needs {}, which does not start: {e}", self.program.display());
                Refusal::new(Code::UnsupportedCapability, message)
            })?,
        };
        // A process that has ended takes no question, which shows in the missing answer.
        let _ = running.questions.send(question);
        let line = running.answers.recv_timeout(self.patience).map_err(|why| {
            let refusal = match why {
                RecvTimeoutError::Timeout => Refusal::new(Code::ActionTimeout, "the desktop did not answer in time"),
                RecvTimeoutError::Disconnected => failed("the process that reads the windows has ended".to_owned()),
            };
            if may_act(ask) { refusal.after_input() } else { refusal }
        })?;
        running.used = Instant::now();
        *slot = Some(running);
        serde_json::from_slice::<Result<Answer, Refusal>>(&line)
            .unwrap_or_else(|e| Err(failed(format!("the answer about the windows is damaged: {e}"))))
    }
}

/// Named as we name pictures: 16 digits of a random number.
fn is_picture(name: &OsStr) -> bool {
    let name = name.to_str().and_then(|name| name.strip_suffix(".png").or_else(|| name.strip_suffix(".jpg")));
    name.is_some_and(|id| id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Makes the folder for pictures, readable for the user only, and removes old ones. Files of others in it stay, and so
/// does who can read them, unless all are hidden. Each picture is readable for the user only in any case.
fn prepare(folder: &Path) -> std::io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(std::io::Error::other("it is a link"));
    }
    let entries = fs::read_dir(folder)?.collect::<std::io::Result<Vec<_>>>()?;
    // Such as those the Finder leaves everywhere.
    let is_hidden = |name: &OsStr| name.as_encoded_bytes().starts_with(b".");
    if entries.iter().map(fs::DirEntry::file_name).all(|name| is_picture(&name) || is_hidden(&name)) {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700))?;
    }
    let now = SystemTime::now();
    for entry in entries {
        let modified = entry.metadata().ok().filter(fs::Metadata::is_file).and_then(|data| data.modified().ok());
        let is_old = modified.and_then(|at| now.duration_since(at).ok()).is_some_and(|age| age > KEPT);
        if is_picture(&entry.file_name()) && is_old {
            // One that stays is tried again next time.
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(())
}

/// Answers questions until nobody asks any more. Must run on the main thread, which macOS tells about applications.
pub fn serve<D: Desktop>(desktop: D, clock: Arc<dyn Clock>, ids: Arc<dyn Ids>, folder: &Path) -> std::io::Result<()> {
    // The daemon does not see what goes wrong here, except in an answer.
    let unusable = || {
        prepare(folder).err().map(|why| {
            let message = format!("computer use cannot keep its pictures in {}: {why}", folder.display());
            Refusal::new(Code::NotReady, message)
        })
    };
    let mut trouble = unusable();
    let mut computer = Computer::new(desktop, clock, ids, folder.to_owned());
    let (asked, questions) = channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().split(b'\n') {
            // The other side has gone.
            let Ok(line) = line else { break };
            if asked.send(line).is_err() {
                break;
            }
        }
    });
    let mut output = std::io::stdout().lock();
    while let Ok(line) = questions.recv_timeout(IDLE) {
        let answer = match serde_json::from_slice::<Question<Ask>>(&line) {
            Ok(question) => {
                if trouble.is_some() {
                    // The user may have dealt with it meanwhile.
                    trouble = unusable();
                }
                match &trouble {
                    Some(why) => Err(why.clone()),
                    None => computer.answer(&question.scope, question.ask),
                }
            }
            Err(e) => Err(Refusal::new(Code::InvalidArgument, format!("not a question: {e}"))),
        };
        let mut answer = serde_json::to_vec(&answer)?;
        answer.push(b'\n');
        output.write_all(&answer)?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]
mod tests {
    use rstest::rstest;

    use super::*;

    const OLD: Duration = Duration::from_secs(25 * 60 * 60);

    fn folder_with(names: &[&str]) -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        for name in names {
            let file = fs::File::create(folder.path().join(name)).unwrap();
            file.set_modified(SystemTime::now() - OLD).unwrap();
        }
        fs::set_permissions(folder.path(), fs::Permissions::from_mode(0o755)).unwrap();
        folder
    }

    fn state(folder: &Path) -> (Vec<String>, u32) {
        let mut names: Vec<_> =
            fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        (names, fs::metadata(folder).unwrap().permissions().mode() & 0o777)
    }

    #[test]
    fn given_old_and_new_pictures_when_preparing_then_the_old_ones_go_and_only_the_user_can_read() {
        // Given
        let folder = folder_with(&["0123456789abcdef.png", "0123456789abcdef.jpg", ".DS_Store"]);
        fs::write(folder.path().join("fedcba9876543210.png"), "new").unwrap();

        // When
        prepare(folder.path()).unwrap();

        // Then
        let left = vec![".DS_Store".to_owned(), "fedcba9876543210.png".to_owned()];
        assert_eq!(state(folder.path()), (left, 0o700));
    }

    #[rstest]
    #[case::pictures_of_the_user("holiday.png")]
    #[case::long_name("0123456789abcdef0.jpg")]
    #[case::other_file("0123456789abcdef.txt")]
    fn given_files_of_somebody_else_when_preparing_then_only_old_pictures_of_ours_go(#[case] name: &str) {
        // Given
        let folder = folder_with(&["0123456789abcdef.png", name]);

        // When
        prepare(folder.path()).unwrap();

        // Then
        assert_eq!(state(folder.path()), (vec![name.to_owned()], 0o755));
    }

    #[test]
    fn given_link_in_the_place_of_the_folder_when_preparing_then_nothing_behind_it_changes() {
        // Given
        let folder = folder_with(&["0123456789abcdef.png"]);
        let place = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(folder.path(), place.path().join("computer")).unwrap();

        // When
        let prepared = prepare(&place.path().join("computer"));

        // Then
        assert!(prepared.is_err());
        assert_eq!(state(folder.path()), (vec!["0123456789abcdef.png".to_owned()], 0o755));
    }
}
