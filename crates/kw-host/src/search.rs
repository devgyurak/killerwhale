//! Walks through the files of a worktree that git does not ignore, and looks for text in them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkMatch};
use ignore::overrides::OverrideBuilder;
use ignore::{DirEntry, WalkBuilder, WalkState};
use kw_core::files::{Cut, Found, FoundFile, FoundLine, HIDDEN, Search};
use kw_core::path::CanonicalPath;
use kw_core::source_control::by_number;

use crate::bring::is_part;

/// A look through files should not take the computer from the agents.
const THREADS: usize = 4;
const MOST_MATCHES: usize = 2000;
const TIMEOUT: Duration = Duration::from_secs(15);
/// Larger ones were not written by hand.
const LARGEST_FILE: u64 = 5 * 1024 * 1024;

fn walk(root: &CanonicalPath, skip: &HashSet<CanonicalPath>) -> WalkBuilder {
    let mut walk = WalkBuilder::new(root.as_path());
    let skip: HashSet<PathBuf> = skip.iter().map(|path| path.as_path().to_path_buf()).collect();
    let is_wanted = move |entry: &DirEntry| {
        let name = entry.file_name();
        let is_hidden = HIDDEN.iter().any(|hidden| name == *hidden) || name == ".jj" || is_part(name);
        entry.depth() == 0 || !(is_hidden || skip.contains(entry.path()))
    };
    // Files with a dot in front are as good as others. `.ignore` files are for other programs.
    walk.hidden(false).ignore(false).threads(THREADS).filter_entry(is_wanted);
    // Tests must not depend on what the person who runs them has told git to ignore.
    walk.git_global(!cfg!(test));
    walk
}

fn is_file(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|kind| kind.is_file() || (kind.is_symlink() && entry.path().is_file()))
}

/// At most so many files, and whether there are more.
pub fn names(root: &CanonicalPath, skip: &HashSet<CanonicalPath>, most: usize) -> (Vec<PathBuf>, bool) {
    let (all, count) = (Mutex::new(Vec::new()), AtomicUsize::new(0));
    walk(root, skip).build_parallel().run(|| {
        let mut own = Batch { names: Vec::new(), all: &all };
        let count = &count;
        Box::new(move |entry| {
            let Ok(entry) = entry else { return WalkState::Continue };
            if !is_file(&entry) {
                return WalkState::Continue;
            }
            if count.fetch_add(1, Ordering::Relaxed) >= most {
                return WalkState::Quit;
            }
            own.names.extend(entry.path().strip_prefix(root.as_path()).map(Path::to_path_buf));
            WalkState::Continue
        })
    });
    let all = all.into_inner().unwrap_or_else(PoisonError::into_inner);
    (all, count.into_inner() > most)
}

/// Names that one thread found. They are handed over when it ends, so that threads do not wait for each other.
struct Batch<'a> {
    names: Vec<PathBuf>,
    all: &'a Mutex<Vec<PathBuf>>,
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        self.all.lock().unwrap_or_else(PoisonError::into_inner).append(&mut self.names);
    }
}

struct Lines<'a> {
    matcher: &'a RegexMatcher,
    lines: Vec<FoundLine>,
    left: &'a AtomicUsize,
    is_over: &'a dyn Fn() -> bool,
}

impl Sink for Lines<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, found: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        let line = String::from_utf8_lossy(found.bytes());
        let mut matches = Vec::new();
        // Places are looked for in the text that is shown, which can differ from the bytes.
        let _ = self.matcher.find_iter(line.trim_end_matches(['\r', '\n']).as_bytes(), |found| {
            matches.push((found.start(), found.end()));
            matches.len() < 100
        });
        let taken = self
            .left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| Some(left.saturating_sub(matches.len().max(1))));
        if taken == Ok(0) {
            return Ok(false);
        }
        let number = found.line_number().and_then(|number| u32::try_from(number).ok()).unwrap_or(u32::MAX);
        self.lines.push(FoundLine::new(number, &line, &matches));
        Ok(!(self.is_over)())
    }
}

pub fn search(
    root: &CanonicalPath,
    skip: &HashSet<CanonicalPath>,
    what: &Search,
    stop: &AtomicBool,
) -> Result<Found, String> {
    if what.text.is_empty() {
        return Ok(Found::default());
    }
    let matcher = RegexMatcherBuilder::new()
        .case_insensitive(!what.match_case)
        .word(what.whole_word)
        .fixed_strings(!what.is_regex)
        .line_terminator(Some(b'\n'))
        .build(&what.text)
        .map_err(|e| e.to_string())?;
    let mut patterns = OverrideBuilder::new(root.as_path());
    for pattern in what.patterns() {
        patterns.add(&pattern).map_err(|e| e.to_string())?;
    }
    let patterns = patterns.build().map_err(|e| e.to_string())?;

    let until = Instant::now() + TIMEOUT;
    let is_over = || stop.load(Ordering::Relaxed) || Instant::now() >= until;
    let (left, files) = (AtomicUsize::new(MOST_MATCHES), Mutex::new(Vec::new()));
    let mut walk = walk(root, skip);
    walk.overrides(patterns).max_filesize(Some(LARGEST_FILE)).build_parallel().run(|| {
        let mut searcher = SearcherBuilder::new().line_number(true).binary_detection(BinaryDetection::quit(0)).build();
        let (matcher, left, files, is_over) = (&matcher, &left, &files, &is_over);
        Box::new(move |entry| {
            if is_over() || left.load(Ordering::Relaxed) == 0 {
                return WalkState::Quit;
            }
            let Some(entry) = entry.ok().filter(is_file) else { return WalkState::Continue };
            let mut sink = Lines { matcher, lines: Vec::new(), left, is_over };
            // One that cannot be read has nothing to show. The others still count.
            let _ = searcher.search_path(matcher, entry.path(), &mut sink);
            if let (false, Ok(path)) = (sink.lines.is_empty(), entry.path().strip_prefix(root.as_path())) {
                let found = FoundFile { path: path.to_path_buf(), lines: sink.lines };
                files.lock().unwrap_or_else(PoisonError::into_inner).push(found);
            }
            WalkState::Continue
        })
    });
    let mut files = files.into_inner().unwrap_or_else(PoisonError::into_inner);
    files.sort_by(|a, b| by_number(&a.path, &b.path));
    let cut = if left.into_inner() == 0 { Some(Cut::TooMany) } else { is_over().then_some(Cut::TooLong) };
    Ok(Found { files, cut })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn worktree() -> (tempfile::TempDir, CanonicalPath) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        };
        write(".git/HEAD", "ref: needle\n");
        write(".gitignore", "dist/\n");
        write("dist/out.js", "needle\n");
        write("node_modules/x/index.js", "needle\n");
        write(".github/ci.yml", "run: needle\n");
        write("src/a.ts", "let Needle = 1;\nlet needles = needle + needle;\n");
        write("src/b.rs", "// caf\u{e9} needle\r\n");
        write("src/data.bin", "needle\0needle");
        write("nested/tree/c.ts", "needle\n");
        (dir, CanonicalPath::new(root).unwrap())
    }

    fn lines(found: &Found) -> Vec<String> {
        let line = |file: &FoundFile, line: &FoundLine| {
            let found: Vec<_> =
                line.matches.iter().map(|(begin, end)| &line.text[*begin as usize..*end as usize]).collect();
            format!("{}:{} {}", file.path.display(), line.number, found.join(","))
        };
        found.files.iter().flat_map(|file| file.lines.iter().map(|it| line(file, it)).collect::<Vec<_>>()).collect()
    }

    fn nested(root: &CanonicalPath) -> HashSet<CanonicalPath> {
        HashSet::from([CanonicalPath::new(root.as_path().join("nested/tree")).unwrap()])
    }

    #[test]
    fn given_worktree_when_naming_its_files_then_ignored_ones_and_other_worktrees_are_left_out() {
        // Given
        let (_dir, root) = worktree();

        // When
        let (mut names, is_cut) = names(&root, &nested(&root), 100);

        // Then
        names.sort();
        assert_eq!(names, [".github/ci.yml", ".gitignore", "src/a.ts", "src/b.rs", "src/data.bin"].map(PathBuf::from));
        assert!(!is_cut);
    }

    #[test]
    fn given_links_when_naming_files_then_those_to_files_count_and_those_to_folders_do_not() {
        // Given
        let (_dir, root) = worktree();
        std::os::unix::fs::symlink("a.ts", root.as_path().join("src/link.ts")).unwrap();
        std::os::unix::fs::symlink("src", root.as_path().join("folder")).unwrap();

        // When
        let (names, _) = names(&root, &HashSet::new(), 100);

        // Then
        assert!(names.contains(&PathBuf::from("src/link.ts")), "{names:?}");
        assert!(!names.contains(&PathBuf::from("folder")), "{names:?}");
    }

    #[test]
    fn given_more_files_than_wanted_when_naming_them_then_it_says_so() {
        // Given
        let (_dir, root) = worktree();

        // When
        let (names, is_cut) = names(&root, &HashSet::new(), 2);

        // Then
        assert_eq!((names.len(), is_cut), (2, true));
    }

    #[rstest]
    #[case::plain(Search::default(), &[".github/ci.yml:1 needle", "src/a.ts:1 Needle", "src/a.ts:2 needle,needle,needle", "src/b.rs:1 needle"])]
    #[case::exact(Search { match_case: true, whole_word: true, ..Search::default() }, &[".github/ci.yml:1 needle", "src/a.ts:2 needle,needle", "src/b.rs:1 needle"])]
    #[case::some_files(Search { include: "*.ts".into(), ..Search::default() }, &["src/a.ts:1 Needle", "src/a.ts:2 needle,needle,needle"])]
    #[case::other_files(Search { exclude: "src/, .github/".into(), ..Search::default() }, &[])]
    fn given_text_when_searching_then_only_files_of_the_worktree_answer(
        #[case] search_: Search,
        #[case] expected: &[&str],
    ) {
        // Given
        let (_dir, root) = worktree();
        let what = Search { text: "needle".into(), ..search_ };

        // When
        let found = search(&root, &nested(&root), &what, &AtomicBool::new(false)).unwrap();

        // Then
        assert_eq!(lines(&found), expected);
        assert_eq!(found.cut, None);
    }

    #[rstest]
    #[case::literal("a+(b", false, Ok(1))]
    #[case::pattern("a.\\(b", true, Ok(1))]
    #[case::broken("a+(b", true, Err(()))]
    fn given_signs_of_a_pattern_when_searching_then_they_count_only_when_asked(
        #[case] text: &str,
        #[case] is_regex: bool,
        #[case] expected: Result<usize, ()>,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x"), "a+(b\n").unwrap();
        let root = CanonicalPath::new(dir.path().canonicalize().unwrap()).unwrap();
        let what = Search { text: text.into(), is_regex, ..Search::default() };

        // When
        let found = search(&root, &HashSet::new(), &what, &AtomicBool::new(false));

        // Then
        assert_eq!(found.map(|found| lines(&found).len()).map_err(drop), expected);
    }

    #[test]
    fn given_text_that_is_everywhere_when_searching_then_it_ends_and_says_that_there_is_more() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("x"), "aaaa\n".repeat(5000)).unwrap();
        let root = CanonicalPath::new(dir.path().canonicalize().unwrap()).unwrap();
        let what = Search { text: "a".into(), ..Search::default() };

        // When
        let found = search(&root, &HashSet::new(), &what, &AtomicBool::new(false)).unwrap();
        let stopped = search(&root, &HashSet::new(), &what, &AtomicBool::new(true)).unwrap();

        // Then
        assert_eq!((found.cut, lines(&found).len()), (Some(Cut::TooMany), MOST_MATCHES / 4));
        assert_eq!((stopped.cut, stopped.files.len()), (Some(Cut::TooLong), 0));
    }
}
