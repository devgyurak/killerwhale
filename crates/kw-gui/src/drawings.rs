//! Drawings (SVG) that anybody may have made.
//!
//! A few letters of one can ask for any amount of time and memory, in more ways than can be counted before. Therefore
//! a process of its own draws each of them, and ends itself when it needs too much. The window only gets the pixels.

#![allow(unsafe_code)]

use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui::{App, Global, RenderImage, SvgRenderer, SvgSize};
use image::RgbaImage;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use kw_core::markdown::{LONGEST_DIAGRAM, STACK, plain_diagram};
use kw_core::path::one_line;
use mermaid_rs_renderer::{LayoutConfig, RenderOptions, Theme, render_strict};
use usvg::{ImageHrefResolver, Options, Tree, WriteOptions, fontdb};

/// The word that asks the program of the window for a drawing instead of a window.
pub const ARGUMENT: &str = "--draw";
/// The words after it when it is a diagram that is written as text.
const DIAGRAMS: [&str; 2] = ["diagram", "dark-diagram"];
/// What the other process ends with when it says why there is no picture.
const REFUSED: u8 = 2;
/// And when it needed too much.
const TOO_MUCH: i32 = 3;
/// Letters of such a reason.
const LONGEST_REASON: usize = 200;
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
/// What finding fonts and libraries needs. The rest of the environment is nobody's business there.
const NEEDED: [&str; 8] = [
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_DATA_DIRS",
    "XDG_CACHE_HOME",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "LD_LIBRARY_PATH",
];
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
    // On Linux this is the program that runs, also when an update has replaced its file.
    let own = || if cfg!(target_os = "linux") { Some("/proc/self/exe".into()) } else { std::env::current_exe().ok() };
    cx.try_global::<Painter>().map(|painter| painter.0.clone()).or_else(own)
}

/// The pixels of a drawing, as the graphics card wants them. None when it is none, or needs too much. Waits for the
/// other process.
pub fn draw(bytes: &[u8], painter: &Path) -> Option<RgbaImage> {
    draw_within(bytes, painter, LONGEST + Duration::from_secs(5))
}

/// The other process ends itself in time. This is for a program that is not the one it should be.
pub fn draw_within(bytes: &[u8], painter: &Path, longest: Duration) -> Option<RgbaImage> {
    // Most files that are no picture are no drawing either.
    if !bytes.windows(3).any(|part| part == b"svg") {
        return None;
    }
    let (code, answer) = ask(bytes, None, painter, longest)?;
    (code == 0).then(|| picture(&answer)).flatten()
}

/// The pixels of a diagram that is written as text, or why there are none.
pub fn draw_diagram(source: &str, is_dark: bool, painter: &Path) -> Result<RgbaImage, String> {
    // Counted as Orca does it.
    if source.encode_utf16().nth(LONGEST_DIAGRAM).is_some() {
        return Err(t!("it is longer than {most} letters", most = LONGEST_DIAGRAM));
    }
    let kind = DIAGRAMS[usize::from(is_dark)];
    let longest = LONGEST + Duration::from_secs(5);
    match ask(source.as_bytes(), Some(kind), painter, longest) {
        Some((0, answer)) => picture(&answer).ok_or_else(|| t!("it has no picture").to_owned()),
        Some((code, answer)) if code == i32::from(REFUSED) => {
            Err(one_line(&String::from_utf8_lossy(&answer)).chars().take(LONGEST_REASON).collect())
        }
        Some((TOO_MUCH, _)) => Err(t!("it needs too much time or memory").to_owned()),
        _ => Err(t!("it could not be understood").to_owned()),
    }
}

/// What the other process answers, and what it ended with. None when it did not end by itself.
fn ask(bytes: &[u8], kind: Option<&str>, painter: &Path, longest: Duration) -> Option<(i32, Vec<u8>)> {
    let mut command = Command::new(painter);
    command
        .arg(ARGUMENT)
        .args(kind)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.env_clear().envs(NEEDED.iter().filter_map(|name| Some((name, std::env::var_os(name)?))));
    if kind.is_some() {
        // Its library would keep fonts there, in a folder of its own. There is no such place.
        command.env("XDG_CACHE_HOME", "/dev/null");
    }
    let mut process = command.spawn().ok()?;
    let (input, output) = (process.stdin.take(), process.stdout.take());
    let (done, answer) = mpsc::channel();
    let bytes = bytes.to_vec();
    let talk = move || {
        // It reads everything before it answers. When it ends earlier, there is no answer to read.
        input?.write_all(&bytes).ok()?;
        let mut answer = Vec::new();
        output?.take(MOST_BYTES).read_to_end(&mut answer).ok()?;
        Some(answer)
    };
    let talking = std::thread::Builder::new().name("drawing".into()).spawn(move || {
        // Whoever has asked may have given up.
        let _ = done.send(talk());
    });
    let answer = talking.ok().and_then(|_| answer.recv_timeout(longest).ok()).flatten();
    if answer.is_none() {
        // It may have ended already.
        let _ = process.kill();
    }
    // All of the answer is here, or it writes to nobody, or it is killed: it ends in any case.
    let code = process.wait().ok()?.code()?;
    Some((code, answer?))
}

fn picture(answer: &[u8]) -> Option<RgbaImage> {
    let (width, rest) = answer.split_first_chunk()?;
    let (height, pixels) = rest.split_first_chunk()?;
    // None when there are not as many pixels as it says.
    let (width, height) = (u32::from_le_bytes(*width), u32::from_le_bytes(*height));
    (pixels.len() as u64 == u64::from(width) * u64::from(height) * 4).then_some(())?;
    RgbaImage::from_raw(width, height, pixels.to_vec())
}

/// The pixels of a drawing as a picture of its real size, with two of them for each point. gpui knows that only of
/// drawings that it has drawn by itself, so it draws one with nothing but these pixels.
pub fn dense(mut pixels: RgbaImage) -> Option<Arc<RenderImage>> {
    pixels.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    let (width, height) = pixels.dimensions();
    let mut file = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut file, CompressionType::Fast, FilterType::NoFilter);
    pixels.write_with_encoder(encoder).ok()?;
    let (across, down) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
    let drawing = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{across}" height="{down}"><image width="{across}" height="{down}" image-rendering="optimizeSpeed" preserveAspectRatio="none" href="data:image/png;base64,{}"/></svg>"#,
        STANDARD.encode(file)
    );
    SvgRenderer::new(Arc::new(())).render_single_frame(drawing.as_bytes(), 1.0).ok()
}

/// Draws what comes in, writes the pixels, and ends. For the other process.
pub fn serve() -> ExitCode {
    std::thread::spawn(watch);
    // Whoever reads a drawing goes down with every level of it.
    let work = std::thread::Builder::new().stack_size(STACK).spawn(|| {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).ok()?;
        let kind = std::env::args().nth(2);
        let (code, answer) = match kind.and_then(|kind| DIAGRAMS.iter().position(|own| *own == kind)) {
            None => (0, pixels(&text)?),
            Some(kind) => match diagram(&text, kind == 1) {
                Ok(drawing) => (0, pixels(&drawing)?),
                Err(why) => (REFUSED, why.into_bytes()),
            },
        };
        let mut output = std::io::stdout();
        output.write_all(&answer).and_then(|()| output.flush()).ok()?;
        Some(code)
    });
    let code = work.ok().and_then(|work| work.join().ok()).flatten();
    code.map_or(ExitCode::FAILURE, ExitCode::from)
}

/// A diagram as a drawing, in the colors of the window.
fn diagram(source: &str, is_dark: bool) -> Result<String, String> {
    let mut theme = if is_dark { Theme::dark() } else { Theme::modern() };
    theme.background = "transparent".to_owned();
    let options = RenderOptions { theme, layout: LayoutConfig::default() };
    render_strict(&plain_diagram(source), options).map_err(|e| e.to_string())
}

fn pixels(text: &str) -> Option<Vec<u8>> {
    // It would open every file that the drawing names. Pictures in the drawing itself, such as the logo in a badge, are
    // read by this process, within its limits.
    let own = ImageHrefResolver {
        resolve_data: ImageHrefResolver::default_data_resolver(),
        resolve_string: Box::new(|_, _| None),
    };
    // Reading the fonts of the computer takes a moment.
    let fonts = if text.contains("text") { FONTS.clone() } else { Arc::default() };
    let options = Options { image_href_resolver: own, fontdb: fonts, ..Options::default() };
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
            unsafe { libc::_exit(TOO_MUCH) };
        }
        std::thread::sleep(LOOK);
    }
}

/// The memory of this process, and the time of the processor.
fn needs() -> Option<(u64, Duration)> {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: The pointer is to a place of the right size, which the call fills when it returns zero.
    let usage = unsafe {
        if libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) != 0 {
            return None;
        }
        usage.assume_init()
    };
    let time = |time: libc::timeval| {
        let (seconds, rest) = (u64::try_from(time.tv_sec).ok()?, u64::try_from(time.tv_usec).ok()?);
        Some(Duration::from_secs(seconds) + Duration::from_micros(rest))
    };
    Some((memory(&usage)?, time(usage.ru_utime)? + time(usage.ru_stime)?))
}

/// The most that it has had.
#[cfg(target_os = "macos")]
fn memory(usage: &libc::rusage) -> Option<u64> {
    u64::try_from(usage.ru_maxrss).ok()
}

/// What it has now. The most that it has had begins with the memory of the window, which has started it.
#[cfg(not(target_os = "macos"))]
fn memory(_: &libc::rusage) -> Option<u64> {
    let about = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = about.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    let kilobytes: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    Some(kilobytes * 1024)
}
