//! Drawings (SVG) that anybody may have made.
//!
//! A few letters of one can ask for any amount of time and memory, in more ways than can be counted before. Therefore
//! a process of its own draws each of them, and ends itself when it needs too much. The window only gets the pixels.

#![allow(unsafe_code)]

use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use gpui::{App, Global, SvgRenderer, SvgSize};
use image::RgbaImage;
use kw_core::markdown::STACK;
use usvg::{ImageHrefResolver, Options, Tree, WriteOptions, fontdb};

/// The word that asks the program of the window for a drawing instead of a window.
pub const ARGUMENT: &str = "--draw";
/// Of the picture. More cannot be seen in the column of a text.
const MOST_PIXELS: f32 = 4_000_000.0;
/// What a picture of this size takes, with rows and columns that are not whole.
const MOST_BYTES: u64 = 17_000_000;
/// With the fonts of the computer.
const MOST_MEMORY: u64 = 512 * 1024 * 1024;
/// Of the processor. It is the same on a computer that is busy.
const MOST_WORK: Duration = Duration::from_secs(5);
/// Also when it waits for something.
const LONGEST: Duration = Duration::from_secs(30);
/// Memory grows by a few megabytes in this time.
const LOOK: Duration = Duration::from_millis(5);

static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// Which program draws, when it is not this one.
pub struct Painter(pub PathBuf);

impl Global for Painter {}

pub fn painter(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Painter>().map(|painter| painter.0.clone()).or_else(|| std::env::current_exe().ok())
}

/// The pixels of a drawing, as the graphics card wants them. None when it is none, or needs too much. Waits for the
/// other process.
pub fn draw(bytes: &[u8], painter: &Path) -> Option<RgbaImage> {
    // Most files that are no picture are no drawing either.
    if !bytes.windows(3).any(|part| part == b"svg") {
        return None;
    }
    let mut command = Command::new(painter);
    command.arg(ARGUMENT).current_dir("/").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut process = command.spawn().ok()?;
    // It reads everything before it answers. When it ends earlier, there is no answer to read.
    let is_sent = process.stdin.take().is_some_and(|mut input| input.write_all(bytes).is_ok());
    let mut answer = Vec::new();
    let is_read = process.stdout.take().is_some_and(|output| output.take(MOST_BYTES).read_to_end(&mut answer).is_ok());
    // It ends when nobody reads any more, and after its time in any case.
    let is_done = process.wait().is_ok_and(|status| status.success());
    if !(is_sent && is_read && is_done) {
        return None;
    }
    let (width, rest) = answer.split_first_chunk()?;
    let (height, pixels) = rest.split_first_chunk()?;
    // None when there are not as many pixels as it says.
    let (width, height) = (u32::from_le_bytes(*width), u32::from_le_bytes(*height));
    (pixels.len() as u64 == u64::from(width) * u64::from(height) * 4).then_some(())?;
    RgbaImage::from_raw(width, height, pixels.to_vec())
}

/// Draws what comes in, writes the pixels, and ends. For the other process.
pub fn serve() -> ExitCode {
    std::thread::spawn(watch);
    // Whoever reads a drawing goes down with every level of it.
    let work = std::thread::Builder::new().stack_size(STACK).spawn(|| {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).ok()?;
        let answer = pixels(&text)?;
        let mut output = std::io::stdout();
        output.write_all(&answer).and_then(|()| output.flush()).ok()
    });
    let is_done = work.is_ok_and(|work| work.join().is_ok_and(|done| done.is_some()));
    if is_done { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn pixels(text: &str) -> Option<Vec<u8>> {
    // It would open every file that the drawing names.
    let nothing = ImageHrefResolver { resolve_data: Box::new(|_, _, _| None), resolve_string: Box::new(|_, _| None) };
    // Reading the fonts of the computer takes a moment.
    let fonts = if text.contains("text") { FONTS.clone() } else { Arc::default() };
    let options = Options { image_href_resolver: nothing, fontdb: fonts, ..Options::default() };
    let tree = Tree::from_str(text, &options).ok()?;
    // gpui draws each twice as large, for dense screens.
    let scale = (MOST_PIXELS / (tree.size().width() * 2.0 * tree.size().height() * 2.0)).sqrt().min(1.0);
    // gpui would read files, too. It gets what is left without them.
    let read = tree.to_string(&WriteOptions::default());
    let drawings = SvgRenderer::new(Arc::new(()));
    let image = drawings.render_parsed(&drawings.parse_svg(read.as_bytes()).ok()?, SvgSize::ScaleFactor(scale)).ok()?;
    let mut answer = Cursor::new(Vec::new());
    for side in [image.size(0).width.0, image.size(0).height.0] {
        answer.write_all(&u32::try_from(side).ok()?.to_le_bytes()).ok()?;
    }
    answer.write_all(image.as_bytes(0)?).ok()?;
    Some(answer.into_inner())
}

/// Ends the process when it needs too much. Nothing in it has to be cleaned up.
fn watch() {
    let start = Instant::now();
    loop {
        let is_too_much = needs().is_none_or(|(memory, work)| memory > MOST_MEMORY || work > MOST_WORK);
        if is_too_much || start.elapsed() > LONGEST {
            // SAFETY: It takes a plain number and does not come back. Unlike `exit`, it waits for no lock that the
            // other thread may hold.
            unsafe { libc::_exit(1) };
        }
        std::thread::sleep(LOOK);
    }
}

/// The most memory that this process has had, and the time of the processor.
fn needs() -> Option<(u64, Duration)> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: The pointer is to a place of the right size, which the call fills when it returns zero.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    // Bytes on macOS, and kilobytes on Linux.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    let seconds = u64::try_from(usage.ru_utime.tv_sec + usage.ru_stime.tv_sec).ok()?;
    Some((u64::try_from(usage.ru_maxrss).ok()? * unit, Duration::from_secs(seconds)))
}
