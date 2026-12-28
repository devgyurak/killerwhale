//! The pictures in a text that anybody may have written.
//!
//! They are read here and not by gpui, which loads what a drawing names, keeps every frame of an animation, and has no
//! limit for the size of one in the text itself.

use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use data_url::DataUrl;
use gpui::{
    App, AppContext as _, Context, ElementId, Entity, EntityId, ImageCacheError, ImageSource, RenderImage,
    SharedString, SharedUri, Subscription, Task, WeakEntity, Window,
};
use gpui_component::text::TextViewState;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, Limits};
use kw_core::files::is_inside;
use kw_core::markdown::{FileLink, Link, STACK, link};
use kw_core::words::text;

use crate::drawings::{dense, draw, draw_diagram, painter};
use crate::files::{Files, Wake};
use crate::preview::{ReaderSignal, Tell};
use crate::web::web;

/// The largest file.
const LARGEST: u64 = 20 * 1024 * 1024;
/// Of one picture, before it is made smaller. Each takes four bytes.
const MOST_PIXELS: u64 = 64_000_000;
/// Of all pictures of a text together, as they are kept.
const MOST_KEPT: u64 = 64_000_000;
/// More cannot be seen in the column of a text, not even with a dense screen and large letters.
const WIDEST: u32 = 3000;
/// Graphics cards take no more than twice of this.
const HIGHEST: u32 = 8192;
/// For all files of a text that turn out to be no picture, and for all of its diagrams, until the text changes. It could
/// name many that need too much.
const MOST_WASTED: Duration = Duration::from_secs(20);
/// Requests at the same time.
const MOST_FETCHING: usize = 4;
/// Why a diagram was not tried.
const NO_TIME: &str = later!("others in this text needed too much time");
/// How often files are looked at when nobody watches them.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often watched pictures are looked at anyway.
const PICTURE_SWEEP: Duration = Duration::from_secs(30);

/// A file as it was when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
}

#[derive(Default)]
struct Picture {
    /// The last frame that wanted it, or why there is none.
    wanted: Cell<u64>,
    /// Nobody has read it yet.
    is_new: bool,
    stamp: Option<Stamp>,
    image: Option<Arc<RenderImage>>,
    /// Why a diagram has no picture.
    why: Option<Why>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Why {
    NoTime,
    Said(SharedString),
}

/// Where a text is, and what may be shown in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub folder: PathBuf,
    pub root: PathBuf,
    pub web: Wanted,
}

/// Which pictures from the web may be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wanted {
    These(Arc<BTreeSet<String>>),
    All,
}

/// The pictures of one view. None is kept while nobody looks.
pub struct Pictures {
    scope: Scope,
    /// The text they are in, which has to be laid out again with every new one.
    text: WeakEntity<TextViewState>,
    items: HashMap<SharedUri, Picture>,
    /// What is read next, in the order of the text, and what is looked at again after that.
    fresh: VecDeque<SharedUri>,
    again: VecDeque<SharedUri>,
    /// Those in the web, which are fetched beside the files.
    far: VecDeque<SharedUri>,
    fetching: usize,
    frame: u64,
    /// The first frame of the text.
    since: u64,
    wasted: Duration,
    views: HashSet<EntityId>,
    is_waiting: bool,
    reading: Option<Task<()>>,
    /// Itself, as whoever asks for a picture has no context of it.
    own: WeakEntity<Self>,
    tell: Arc<Tell>,
    watched: Vec<PathBuf>,
    seen_watch: u64,
    is_watching: bool,
    wake: async_channel::Sender<Wake>,
    woken: async_channel::Receiver<Wake>,
    wait_round: u64,
    announce_scheduled: bool,
    _files: Subscription,
}

impl Pictures {
    fn new(
        scope: Scope,
        text: WeakEntity<TextViewState>,
        tell: Arc<Tell>,
        files: Entity<Files>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|pictures, cx| {
            for image in pictures.items.drain().filter_map(|(_, picture)| picture.image) {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let seen_watch = files.read(cx).watch_serial();
        let is_watching = files.read(cx).is_watching();
        let _files = cx.observe(&files, |pictures, files, cx| {
            let serial = files.read(cx).watch_serial();
            let is_watching = files.read(cx).is_watching();
            if serial != pictures.seen_watch || is_watching != pictures.is_watching {
                pictures.seen_watch = serial;
                pictures.is_watching = is_watching;
                pictures.wake_again(cx);
            }
        });
        let (wake, woken) = async_channel::bounded(64);
        Self {
            scope,
            text,
            items: HashMap::new(),
            fresh: VecDeque::new(),
            again: VecDeque::new(),
            far: VecDeque::new(),
            fetching: 0,
            frame: 0,
            since: 0,
            wasted: Duration::ZERO,
            views: HashSet::new(),
            is_waiting: true,
            reading: None,
            own: cx.weak_entity(),
            tell,
            watched: Vec::new(),
            seen_watch,
            is_watching,
            wake,
            woken,
            wait_round: 0,
            announce_scheduled: false,
            _files,
        }
    }

    /// The picture files whose changes matter now, relative to the workspace root.
    pub(crate) fn watch_paths(&self) -> Vec<PathBuf> {
        let root = &self.scope.root;
        let folder = &self.scope.folder;
        let mut paths = BTreeSet::new();
        for (address, own) in &self.items {
            if own.wanted.get() != self.frame {
                continue;
            }
            let Some(path) = picture(address, folder, root) else { continue };
            let Ok(relative) = path.strip_prefix(root) else { continue };
            if is_inside(relative) {
                paths.insert(relative.to_path_buf());
            }
        }
        paths.into_iter().collect()
    }

    pub(crate) fn announce(&mut self, cx: &mut Context<Self>) {
        if self.announce_scheduled {
            return;
        }
        self.announce_scheduled = true;
        let own = cx.weak_entity();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let _ = own.update(cx, |pictures, cx| {
                pictures.announce_scheduled = false;
                pictures.flush_announce(cx);
            });
        })
        .detach();
    }

    fn flush_announce(&mut self, cx: &mut Context<Self>) {
        let paths = self.watch_paths();
        if paths == self.watched {
            return;
        }
        self.watched = paths;
        let tell = self.tell.clone();
        (tell)(ReaderSignal::Pictures, cx);
    }

    fn wake_again(&mut self, cx: &mut Context<Self>) {
        if self.is_waiting {
            self.look_again();
            self.announce(cx);
            self.read(cx);
        } else {
            let _ = self.wake.try_send(Wake::Now);
        }
    }

    /// Reads one picture after the other, and again when a file has changed.
    fn read(&mut self, cx: &mut App) {
        self.is_waiting = false;
        let pictures = self.own.clone();
        self.reading = Some(cx.spawn(async move |cx| {
            loop {
                let Ok(next) = pictures.update(cx, |pictures, _| pictures.next()) else { return };
                let Some((address, stamp)) = next else {
                    let Ok((generation, wake, woken, wait)) = pictures.update(cx, |pictures, _| {
                        pictures.is_waiting = true;
                        pictures.wait_round += 1;
                        let wait = if pictures.is_watching { PICTURE_SWEEP } else { LOOK_AGAIN };
                        (pictures.wait_round, pictures.wake.clone(), pictures.woken.clone(), wait)
                    }) else {
                        return;
                    };
                    let executor = cx.background_executor().clone();
                    let timer = executor.timer(wait);
                    let timer_wake = wake;
                    cx.background_spawn(async move {
                        timer.await;
                        let _ = timer_wake.try_send(Wake::Timer(generation));
                    })
                    .detach();
                    loop {
                        match woken.recv().await {
                            Ok(Wake::Now) => break,
                            Ok(Wake::Timer(round)) if round == generation => break,
                            Ok(Wake::Timer(_) | Wake::Event) => continue,
                            Err(_) => return,
                        }
                    }
                    let again = pictures.update(cx, |pictures, cx| {
                        pictures.is_waiting = false;
                        pictures.look_again();
                        pictures.announce(cx);
                    });
                    if again.is_err() {
                        return;
                    }
                    continue;
                };
                let work = pictures.update(cx, |pictures, cx| {
                    let Scope { folder, root, .. } = pictures.scope.clone();
                    let painter = painter(cx).filter(|_| pictures.wasted < MOST_WASTED);
                    let address = address.clone();
                    cx.background_executor().spawn(async move {
                        let found = stamp_of(&address, &folder, &root);
                        if stamp.is_some_and(|stamp| stamp == found) {
                            return None;
                        }
                        if let Some((source, is_dark)) = diagram_in(&address) {
                            let said = |why: &str| Why::Said(why.to_owned().into());
                            let source = source.to_owned();
                            let draw = move || match painter {
                                Some(painter) => {
                                    let pixels = draw_diagram(&source, is_dark, &painter).map_err(|why| said(&why))?;
                                    dense(pixels).ok_or_else(|| said(t!("it has no picture")))
                                }
                                None => Err(Why::NoTime),
                            };
                            let drawn = on_deep_stack(draw).await.unwrap_or_else(|| Err(said(t!("it has no picture"))));
                            return Some(match drawn {
                                Ok(image) => (None, Some(image), None),
                                Err(why) => (None, None, Some(why)),
                            });
                        }
                        if found.is_none() && !address.starts_with("data:") {
                            return Some((None, None, None));
                        }
                        let own = found.clone();
                        let image =
                            on_deep_stack(move || load(&address, own.as_ref(), painter.as_deref())).await.flatten();
                        Some((found, image, None))
                    })
                });
                let Ok(work) = work else { return };
                let start = Instant::now();
                let Some((stamp, image, why)) = work.await else { continue };
                let wasted = match image {
                    None => start.elapsed(),
                    // Many slow ones would keep the computer busy, too, but some are drawn again when they come back.
                    Some(_) if diagram_in(&address).is_some() => start.elapsed() / 4,
                    Some(_) => Duration::ZERO,
                };
                let keep = |pictures: &mut Self, cx: &mut Context<Self>| {
                    pictures.wasted += wasted;
                    if let Some(picture) = pictures.items.get_mut(&address) {
                        picture.why = why;
                    }
                    pictures.keep(&address, stamp, image, cx);
                };
                if pictures.update(cx, keep).is_err() {
                    return;
                }
            }
        }));
    }

    fn is_far(&self, address: &str) -> bool {
        let is_wanted = match &self.scope.web {
            Wanted::These(own) => own.contains(address),
            Wanted::All => true,
        };
        is_wanted && address.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("https://"))
    }

    /// Whatever was not there gets another chance when more may be loaded.
    fn look_from(&mut self, scope: Scope) {
        if self.scope == scope {
            return;
        }
        let gone =
            self.items.iter().filter(|(address, own)| own.image.is_none() && !(own.is_new && self.is_far(address)));
        let gone: Vec<_> = gone.map(|(address, _)| address.clone()).collect();
        gone.iter().for_each(|address| {
            self.items.remove(address);
        });
        self.scope = scope;
    }

    /// The text is another one. It gets all of its time, and what only the old one had is not read any more.
    pub fn begin_anew(&mut self) {
        self.wasted = Duration::ZERO;
        for address in self.fresh.drain(..) {
            self.items.remove(&address);
        }
        // All of a text is laid out once, so whoever did not ask since the last one is in none of them any more. One that was
        // never drawn says nothing about that.
        let since = if self.frame < self.since { 0 } else { std::mem::replace(&mut self.since, self.frame + 1) };
        self.items.retain(|_, picture| {
            let is_asked = picture.wanted.get() >= since;
            picture.why.as_ref().is_none_or(|why| is_asked && *why != Why::NoTime)
        });
    }

    /// Fetches some at the same time, each only once.
    fn fetch(&mut self, cx: &mut App) {
        while self.fetching < MOST_FETCHING
            && let Some(address) = self.far.pop_front()
        {
            self.fetching += 1;
            let pictures = self.own.clone();
            let web = web(cx).0;
            let painter = painter(cx).filter(|_| self.wasted < MOST_WASTED);
            let wanted = address.to_string();
            let work = cx.background_executor().spawn(async move {
                let bytes = web(&wanted)?;
                let start = Instant::now();
                let image = on_deep_stack(move || of_bytes(&bytes, painter.as_deref())).await.flatten();
                let wasted = if image.is_none() { start.elapsed() } else { Duration::ZERO };
                Some((image, wasted))
            });
            cx.spawn(async move |cx| {
                let (image, wasted) = work.await.unwrap_or_default();
                // Without a view nobody waits for it.
                let _ = pictures.update(cx, |pictures, cx| {
                    pictures.fetching -= 1;
                    pictures.wasted += wasted;
                    pictures.keep(&address, None, image, cx);
                    pictures.fetch(cx);
                });
            })
            .detach();
        }
    }

    /// New ones first, and of these what somebody sees. Then what is looked at again, with the stamp it had.
    #[allow(clippy::option_option, reason = "nobody has looked, or there was no file")]
    fn next(&mut self) -> Option<(SharedUri, Option<Option<Stamp>>)> {
        loop {
            let is_seen =
                |address: &SharedUri| self.items.get(address).is_some_and(|own| own.wanted.get() == self.frame);
            let first = self.fresh.iter().position(is_seen).unwrap_or(0);
            let address = self.fresh.remove(first).or_else(|| self.again.pop_front())?;
            if let Some(picture) = self.items.get(&address) {
                let stamp = (!picture.is_new).then(|| picture.stamp.clone());
                return Some((address, stamp));
            }
        }
    }

    /// Whatever the last frame wanted may have changed. The others are looked at when somebody sees them again.
    fn look_again(&mut self) {
        let frame = self.frame;
        self.items
            .retain(|_, picture| picture.wanted.get() == frame || picture.image.is_some() || picture.why.is_some());
        let seen =
            self.items.iter().filter(|(address, picture)| picture.wanted.get() == frame && !self.is_far(address));
        self.again = seen.map(|(address, _)| address.clone()).collect();
    }

    fn keep(
        &mut self,
        address: &SharedUri,
        stamp: Option<Stamp>,
        image: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let Some(picture) = self.items.get_mut(address) else { return };
        if let Some(old) = picture.image.take() {
            cx.drop_image(old, None);
        }
        let new = image.as_deref().map_or(0, pixels);
        let kept = self.items.iter().filter_map(|(address, picture)| {
            Some(Kept {
                address: address.clone(),
                wanted: picture.wanted.get(),
                pixels: pixels(picture.image.as_deref()?),
            })
        });
        let room = make_room(kept.collect(), new, self.frame);
        let image = image.filter(|_| room.is_some());
        for address in room.into_iter().flatten() {
            if let Some(old) = self.items.remove(&address).and_then(|picture| picture.image) {
                cx.drop_image(old, None);
            }
        }
        let Some(picture) = self.items.get_mut(address) else { return };
        (picture.is_new, picture.stamp, picture.image) = (false, stamp, image);
        for view in &self.views {
            App::notify(cx, *view);
        }
        // Without a text nobody looks. Its lines are as high as they were without the picture.
        let _ = self.text.update(cx, TextViewState::invalidate_inline_layout);
    }
}

impl Pictures {
    /// Why there is no picture of this diagram.
    pub fn reason(&self, address: &SharedUri) -> Option<SharedString> {
        let picture = self.items.get(address)?;
        let why = picture.why.clone()?;
        picture.wanted.set(self.frame);
        Some(match why {
            Why::NoTime => text(NO_TIME).into(),
            Why::Said(why) => why,
        })
    }
}

struct Kept {
    address: SharedUri,
    wanted: u64,
    pixels: u64,
}

/// Which pictures go for a new one, those first that nobody has wanted for the longest time. None when there is no room
/// without those that somebody sees.
fn make_room(mut kept: Vec<Kept>, new: u64, frame: u64) -> Option<Vec<SharedUri>> {
    let mut sum = new + kept.iter().map(|picture| picture.pixels).sum::<u64>();
    kept.sort_by_key(|picture| picture.wanted);
    let mut gone = Vec::new();
    for picture in kept.into_iter().filter(|picture| picture.wanted < frame) {
        if sum <= MOST_KEPT {
            break;
        }
        sum -= picture.pixels;
        gone.push(picture.address);
    }
    (sum <= MOST_KEPT).then_some(gone)
}

fn pixels(image: &RenderImage) -> u64 {
    let size = image.size(0);
    u64::try_from(i64::from(size.width.0) * i64::from(size.height.0)).unwrap_or(u64::MAX)
}

impl Pictures {
    /// What a drawing gets for an address: nothing as long as it is not known.
    fn find(
        &mut self,
        address: &SharedUri,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.views.insert(window.current_view());
        if let Some(picture) = self.items.get_mut(address) {
            picture.wanted.set(self.frame);
            let answer = match &picture.image {
                Some(image) => Some(Ok(image.clone())),
                None if picture.is_new => None,
                None => missing(),
            };
            self.announce(cx);
            return answer;
        }
        self.items
            .insert(address.clone(), Picture { wanted: Cell::new(self.frame), is_new: true, ..Picture::default() });
        self.announce(cx);
        if self.is_far(address) {
            self.far.push_back(address.clone());
            self.fetch(cx);
            return None;
        }
        self.fresh.push_back(address.clone());
        if self.is_waiting {
            self.read(cx);
        }
        None
    }
}

/// The text that stands for the picture is shown instead.
fn missing() -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    Some(Err(ImageCacheError::Asset(t!("there is no such picture in the workspace").into())))
}

/// The pictures of a text, as long as it is drawn: the state of an element ends with the first frame without it.
pub fn pictures(
    scope: Scope,
    text: &Entity<TextViewState>,
    tell: Arc<Tell>,
    files: &Entity<Files>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<Pictures> {
    let text = text.downgrade();
    let id: ElementId = SharedString::from(scope.folder.to_string_lossy().into_owned()).into();
    let files = files.clone();
    let pictures = window.use_keyed_state(id, cx, |_, cx| Pictures::new(scope.clone(), text, tell, files, cx));
    pictures.update(cx, |pictures, cx| {
        pictures.look_from(scope);
        pictures.frame += 1;
        pictures.announce(cx);
    });
    pictures
}

/// Before the text of a diagram that is an address here.
const DIAGRAM: [&str; 2] = ["diagram:", "dark-diagram:"];

pub fn diagram(source: &str, is_dark: bool) -> SharedUri {
    format!("{}{source}", DIAGRAM[usize::from(is_dark)]).into()
}

fn diagram_in(address: &str) -> Option<(&str, bool)> {
    let own = |at: usize| Some((address.strip_prefix(DIAGRAM[at])?, at == 1));
    own(0).or_else(|| own(1))
}

/// What a text calls a picture. A diagram has an address only here, and nobody can write it.
pub fn named(pictures: WeakEntity<Pictures>, address: &SharedUri) -> ImageSource {
    if diagram_in(address).is_some() {
        return ImageSource::Custom(Arc::new(|_, _| missing()));
    }
    source(pictures, address)
}

/// An address as something that can be drawn. gpui itself would ask the disk or the web for it.
pub fn source(pictures: WeakEntity<Pictures>, address: &SharedUri) -> ImageSource {
    let address = address.clone();
    ImageSource::Custom(Arc::new(move |window, cx| {
        pictures.update(cx, |pictures, cx| pictures.find(&address, window, cx)).unwrap_or_else(|_| missing())
    }))
}

/// Runs what goes down with every level of a text that somebody else has written. The threads for other work have a
/// small stack. None when it could not run to its end.
pub async fn on_deep_stack<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, result) = async_channel::bounded(1);
    let thread = std::thread::Builder::new().name("deep".into()).stack_size(STACK);
    let run = move || {
        // Whoever has asked may be gone by now.
        let _ = done.send_blocking(work());
    };
    thread.spawn(run).ok()?;
    result.recv().await.ok()
}

/// The file with a picture. None for those in the web, which only the user can ask for: whoever wrote the text would
/// learn from the request that and when somebody reads it, and an agent could put what it has read into the address.
fn picture(address: &str, folder: &Path, root: &Path) -> Option<PathBuf> {
    match link(address, folder)? {
        Link::File(FileLink { path, .. }) if path.starts_with(root) => Some(path),
        _ => None,
    }
}

/// None when there is no such file, or a link leads out of the workspace or to something that never ends.
fn stamp_of(address: &str, folder: &Path, root: &Path) -> Option<Stamp> {
    // What cannot be read is not shown.
    let path = picture(address, folder, root)?.canonicalize().ok()?;
    let about = path.metadata().ok()?;
    let is_inside = path.starts_with(root.canonicalize().ok()?);
    let stamp = Stamp { path, modified: about.modified().ok(), size: about.len() };
    (is_inside && about.is_file() && stamp.size <= LARGEST).then_some(stamp)
}

fn load(address: &str, file: Option<&Stamp>, painter: Option<&Path>) -> Option<Arc<RenderImage>> {
    let bytes = if let Some(file) = file {
        let mut bytes = Vec::new();
        // It may have grown since then.
        File::open(&file.path).ok()?.take(LARGEST).read_to_end(&mut bytes).ok()?;
        bytes
    } else {
        // The text with it has passed a limit already.
        DataUrl::process(address).ok()?.decode_to_vec().ok()?.0
    };
    of_bytes(&bytes, painter)
}

fn of_bytes(bytes: &[u8], painter: Option<&Path>) -> Option<Arc<RenderImage>> {
    match image::guess_format(bytes) {
        Ok(format) => Some(Arc::new(RenderImage::new([Frame::new(still(bytes, format)?)]))),
        Err(_) => dense(draw(bytes, painter?)?),
    }
}

/// The first frame, as the graphics card wants it.
fn still(bytes: &[u8], format: ImageFormat) -> Option<image::RgbaImage> {
    use ImageFormat::{Bmp, Gif, Jpeg, Png, WebP};
    if !matches!(format, Png | Jpeg | Gif | WebP | Bmp) {
        return None;
    }
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_alloc = Some(MOST_PIXELS * 8);
    decoder.set_limits(limits).ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    if image.width() > WIDEST || image.height() > HIGHEST {
        image = image.thumbnail(WIDEST, HIGHEST);
    }
    let mut image = image.into_rgba8();
    image.pixels_mut().for_each(|pixel| pixel.0.swap(0, 2));
    Some(image)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::beside_the_text("a%20b.png", Some("/repo/docs/a b.png"))]
    #[case::in_another_folder("../assets/logo.svg", Some("/repo/assets/logo.svg"))]
    #[case::outside("../../private.png", None)]
    #[case::whole_path_outside("/etc/logo.png", None)]
    #[case::web("https://example.com/pixel.png?secret", None)]
    #[case::other_scheme("ftp://example.com/a.png", None)]
    fn given_address_of_a_picture_when_loading_it_then_only_files_of_the_workspace_are_read(
        #[case] address: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let (folder, root) = (Path::new("/repo/docs"), Path::new("/repo"));

        // When
        let picture = picture(address, folder, root);

        // Then
        assert_eq!(picture, expected.map(PathBuf::from));
    }

    #[rstest]
    #[case::file("a.png", true)]
    #[case::link_to_a_file_inside("inside.png", true)]
    #[case::link_to_a_file_outside("outside.png", false)]
    #[case::link_to_something_without_an_end("endless.png", false)]
    #[case::folder("docs", false)]
    #[case::huge("huge.png", false)]
    #[case::missing("missing.png", false)]
    fn given_path_of_a_picture_when_looking_where_it_is_then_only_a_file_of_the_workspace_is_read(
        #[case] name: &str,
        #[case] expected: bool,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("a.png"), "a").unwrap();
        std::fs::write(dir.path().join("secret.png"), "a").unwrap();
        std::fs::File::create(root.join("huge.png")).unwrap().set_len(20 * 1024 * 1024 + 1).unwrap();
        std::os::unix::fs::symlink("a.png", root.join("inside.png")).unwrap();
        std::os::unix::fs::symlink("../secret.png", root.join("outside.png")).unwrap();
        std::os::unix::fs::symlink("/dev/zero", root.join("endless.png")).unwrap();

        // When
        let found = stamp_of(name, &root, &root);

        // Then
        assert_eq!(found.is_some(), expected);
    }

    fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        let frame =
            || Frame::new(image::RgbaImage::from_pixel(width.into(), height.into(), image::Rgba([9, 9, 9, 255])));
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
        encoder.encode_frames((0..frames).map(|_| frame())).unwrap();
        drop(encoder);
        bytes
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::GrayImage::new(width, height).write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// An animation would keep a picture of the whole canvas for every frame.
    #[rstest]
    #[case::animation(gif(20, 10, 30), Some((20, 10)))]
    #[case::wide(png(6000, 10), Some((3000, 5)))]
    #[case::high(png(10, 16_384), Some((5, 8192)))]
    #[case::more_pixels_than_memory(png(8001, 8000), None)]
    #[case::no_picture(b"text".to_vec(), None)]
    fn given_picture_when_loading_it_then_it_is_one_frame_of_a_size_that_the_window_can_keep(
        #[case] bytes: Vec<u8>,
        #[case] expected: Option<(i32, i32)>,
    ) {
        // Given
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), bytes).unwrap();
        let file = stamp_of("a", dir.path(), dir.path());

        // When
        let image = load("a", file.as_ref(), None);

        // Then
        let size = image.as_ref().map(|image| (image.size(0).width.0, image.size(0).height.0));
        assert_eq!((size, image.map_or(1, |image| image.frame_count())), (expected, 1));
    }

    #[rstest]
    #[case::in_the_text(
        "data:image/bmp;base64,Qk06AAAAAAAAADYAAAAoAAAAAQAAAAEAAAABABgAAAAAAAQAAAAAAAAAAAAAAAAAAAAAAAAA////AA==",
        true
    )]
    #[case::web("https://example.com/a.png", false)]
    #[case::other_text("data:text/plain,a", false)]
    fn given_address_without_a_file_when_loading_it_then_only_the_text_itself_is_read(
        #[case] address: &str,
        #[case] expected: bool,
    ) {
        // Given
        let painter = None;

        // When
        let image = load(address, None, painter);

        // Then
        assert_eq!(image.is_some(), expected);
    }

    fn kept(address: &'static str, wanted: u64, pixels: u64) -> Kept {
        Kept { address: address.into(), wanted, pixels }
    }

    #[rstest]
    #[case::enough(10_000_000, Some(vec![]))]
    #[case::one_goes(20_000_000, Some(vec!["old"]))]
    #[case::all_that_nobody_sees(40_000_000, Some(vec!["old", "older than now"]))]
    #[case::too_large(50_000_000, None)]
    fn given_pictures_when_another_one_comes_then_those_go_that_nobody_has_seen_for_long(
        #[case] new: u64,
        #[case] expected: Option<Vec<&'static str>>,
    ) {
        // Given
        let pictures =
            vec![kept("seen", 9, 20_000_000), kept("older than now", 8, 20_000_000), kept("old", 3, 10_000_000)];

        // When
        let gone = make_room(pictures, new, 9);

        // Then
        assert_eq!(gone, expected.map(|gone| gone.into_iter().map(SharedUri::from).collect()));
    }
}
