//! Time to list and to search the files of a folder: `cargo run --release -p kw-host --example measure -- <folder> <text>`
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use kw_app::ports::FileTree;
use kw_core::files::{Names, Search};
use kw_core::path::CanonicalPath;

#[allow(clippy::unwrap_used, reason = "a tool for developers")]
fn main() {
    let mut args = std::env::args().skip(1);
    let root = CanonicalPath::new(Path::new(&args.next().unwrap()).canonicalize().unwrap()).unwrap();
    let text = args.next().unwrap();
    let tree = kw_host::DiskTree::default();
    let begin = Instant::now();
    let (names, _) = tree.names(&root, &[], 100_000).unwrap();
    println!("{} names: {:?}", names.len(), begin.elapsed());
    let begin = Instant::now();
    let names = Names::new(names);
    println!("prepared: {:?}", begin.elapsed());
    let begin = Instant::now();
    let best = names.find("persist store", &[], 50).first().map(|path| path.display().to_string());
    println!("found {best:?}: {:?}", begin.elapsed());
    let begin = Instant::now();
    let found = tree.search(&root, &[], &Search { text, ..Search::default() }, &AtomicBool::new(false)).unwrap();
    println!("{} files with it, cut: {:?}: {:?}", found.files.len(), found.cut, begin.elapsed());
}
