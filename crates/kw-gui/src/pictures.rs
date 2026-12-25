//! The pictures in a text that anybody may have written.
//!
//! They are read here and not by gpui, which loads what a drawing names, keeps every frame of an animation, and has no
//! limit for the size of one in the text itself.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use data_url::DataUrl;
use gpui::prelude::*;
use gpui::{
    AnyImageCache, App, Context, ElementId, Entity, EntityId, ImageCache, ImageCacheError, ImageCacheProvider,
    RenderImage, Resource, SharedString, SharedUri, SvgRenderer, SvgSize, Task, WeakEntity, Window,
};
use image::{DynamicImage, Frame, ImageDecoder as _, ImageFormat, ImageReader, Limits};
use kw_core::markdown::{FileLink, Link, STACK, link};
use kw_core::svg::harmless_size;

/// The largest file.
const LARGEST: u64 = 20 * 1024 * 1024;
/// The largest text of a drawing.
const LARGEST_DRAWING: usize = 4 * 1024 * 1024;
/// Of one picture, before it is made smaller. Each takes four bytes.
const MOST_PIXELS: u64 = 64_000_000;
/// Of one drawing. Every layer of it needs as many.
const MOST_DRAWN: f32 = 4_000_000.0;
/// Of all pictures of a text together, as they are kept.
const MOST_KEPT: u64 = 64_000_000;
/// More cannot be seen in the column of a text, not even with a dense screen and large letters.
const WIDEST: u32 = 3000;
/// Graphics cards take no more than twice of this.
const HIGHEST: u32 = 8192;
/// How often files are looked at, as those in tabs.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// A file as it was when it was read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    size: u64,
}

#[derive(Default)]
struct Picture {
    /// They are read as they come in the text.
    order: usize,
    /// Nobody has read it yet.
    is_new: bool,
    was_looked_at: bool,
    stamp: Option<Stamp>,
    image: Option<Arc<RenderImage>>,
}

/// The pictures of one view. None is kept while nobody looks.
struct Pictures {
    folder: PathBuf,
    root: PathBuf,
    items: HashMap<SharedUri, Picture>,
    views: HashSet<EntityId>,
    is_waiting: bool,
    reading: Option<Task<()>>,
    /// Itself, as whoever asks for a picture has no context of it.
    own: WeakEntity<Self>,
}

impl Pictures {
    fn new(folder: PathBuf, root: PathBuf, cx: &mut App) -> Entity<Self> {
        let pictures = cx.new(|cx| Self {
            folder,
            root,
            items: HashMap::new(),
            views: HashSet::new(),
            is_waiting: true,
            reading: None,
            own: cx.weak_entity(),
        });
        cx.observe_release(&pictures, |pictures, cx| {
            for image in pictures.items.drain().filter_map(|(_, picture)| picture.image) {
                cx.drop_image(image, None);
            }
        })
        .detach();
        pictures
    }

    /// Reads one picture after the other, and again when a file has changed.
    fn read(&mut self, cx: &mut App) {
        self.is_waiting = false;
        let pictures = self.own.clone();
        self.reading = Some(cx.spawn(async move |cx| {
            loop {
                let Ok(next) = pictures.update(cx, |pictures, _| pictures.next()) else { return };
                let Some((address, stamp)) = next else {
                    if pictures.update(cx, |pictures, _| pictures.is_waiting = true).is_err() {
                        return;
                    }
                    cx.background_executor().timer(LOOK_AGAIN).await;
                    let again = pictures.update(cx, |pictures, _| {
                        pictures.is_waiting = false;
                        pictures.items.values_mut().for_each(|picture| picture.was_looked_at = false);
                    });
                    if again.is_err() {
                        return;
                    }
                    continue;
                };
                let work = pictures.update(cx, |pictures, cx| {
                    let (folder, root) = (pictures.folder.clone(), pictures.root.clone());
                    let (address, drawings) = (address.clone(), cx.svg_renderer());
                    cx.background_executor().spawn(async move {
                        let found = stamp_of(&address, &folder, &root);
                        if stamp.is_some_and(|stamp| stamp == found) {
                            return None;
                        }
                        let own = found.clone();
                        let image = on_deep_stack(move || load(&address, own.as_ref(), &drawings)).await.flatten();
                        Some((found, image))
                    })
                });
                let Ok(work) = work else { return };
                let Some((stamp, image)) = work.await else { continue };
                if pictures.update(cx, |pictures, cx| pictures.keep(&address, stamp, image, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// New ones first, then what has not been looked at in this round, with the stamp it had.
    #[allow(clippy::option_option, reason = "nobody has looked, or there was no file")]
    fn next(&mut self) -> Option<(SharedUri, Option<Option<Stamp>>)> {
        let is_open = |picture: &&mut Picture| !picture.was_looked_at;
        let open = self.items.iter_mut().filter(|(_, picture)| is_open(picture));
        let (address, picture) = open.into_iter().min_by_key(|(_, picture)| (!picture.is_new, picture.order))?;
        picture.was_looked_at = true;
        Some((address.clone(), (!picture.is_new).then(|| picture.stamp.clone())))
    }

    fn keep(
        &mut self,
        address: &SharedUri,
        stamp: Option<Stamp>,
        image: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        let others = self.items.iter().filter(|(other, _)| *other != address);
        let kept: u64 = others.filter_map(|(_, picture)| picture.image.as_deref()).map(pixels).sum();
        let image = image.filter(|image| kept + pixels(image) <= MOST_KEPT);
        let Some(picture) = self.items.get_mut(address) else { return };
        let old = std::mem::replace(&mut picture.image, image);
        (picture.is_new, picture.stamp) = (false, stamp);
        if let Some(old) = old {
            cx.drop_image(old, None);
        }
        for view in &self.views {
            App::notify(cx, *view);
        }
    }
}

fn pixels(image: &RenderImage) -> u64 {
    let size = image.size(0);
    u64::try_from(i64::from(size.width.0) * i64::from(size.height.0)).unwrap_or(u64::MAX)
}

impl ImageCache for Pictures {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        // The text that stands for the picture is shown instead.
        let missing = || Some(Err(ImageCacheError::Asset("there is no such picture in the workspace".into())));
        let Resource::Uri(address) = resource else { return missing() };
        self.views.insert(window.current_view());
        if let Some(picture) = self.items.get(address) {
            return match &picture.image {
                Some(image) => Some(Ok(image.clone())),
                None if picture.is_new => None,
                None => missing(),
            };
        }
        let order = self.items.len();
        self.items.insert(address.clone(), Picture { order, is_new: true, ..Picture::default() });
        if self.is_waiting {
            self.read(cx);
        }
        None
    }
}

/// Keeps the pictures as long as the text is drawn.
pub struct ShownPictures {
    pub folder: PathBuf,
    pub root: PathBuf,
}

impl ImageCacheProvider for ShownPictures {
    /// The state of an element ends with the first frame without it.
    fn provide(&mut self, window: &mut Window, cx: &mut App) -> AnyImageCache {
        let id: ElementId = SharedString::from(self.folder.to_string_lossy().into_owned()).into();
        window
            .with_global_id(id, |id, window| {
                window.with_element_state::<Entity<Pictures>, _>(id, |pictures, _| {
                    let pictures =
                        pictures.unwrap_or_else(|| Pictures::new(self.folder.clone(), self.root.clone(), cx));
                    (pictures.clone(), pictures)
                })
            })
            .into()
    }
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

/// The file with a picture. None for those in the web: whoever wrote the text would learn from the request that and when
/// somebody reads it, and an agent could put what it has read into the address.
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

fn load(address: &str, file: Option<&Stamp>, drawings: &SvgRenderer) -> Option<Arc<RenderImage>> {
    let bytes = if let Some(file) = file {
        let mut bytes = Vec::new();
        // It may have grown since then.
        File::open(&file.path).ok()?.take(LARGEST).read_to_end(&mut bytes).ok()?;
        bytes
    } else {
        // The text with it has passed a limit already.
        DataUrl::process(address).ok()?.decode_to_vec().ok()?.0
    };
    match image::guess_format(&bytes) {
        Ok(format) => Some(Arc::new(RenderImage::new([Frame::new(still(&bytes, format)?)]))),
        Err(_) => drawing(&bytes, drawings),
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

fn drawing(bytes: &[u8], drawings: &SvgRenderer) -> Option<Arc<RenderImage>> {
    let text = std::str::from_utf8(bytes.get(..LARGEST_DRAWING.min(bytes.len()))?).ok()?;
    let (width, height) = harmless_size(text)?;
    // gpui draws each twice as large, for dense screens.
    let scale = (MOST_DRAWN / (width * 2.0 * height * 2.0)).sqrt().min(1.0);
    drawings.render_parsed(&drawings.parse_svg(text.as_bytes()).ok()?, SvgSize::ScaleFactor(scale)).ok()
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
    #[case::drawing(br#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"/>"#.to_vec(), Some((60, 40)))]
    #[case::huge_drawing(br#"<svg xmlns="http://www.w3.org/2000/svg" width="80000" height="80000"/>"#.to_vec(), Some((2000, 2000)))]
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
        let image = load("a", file.as_ref(), &SvgRenderer::new(Arc::new(())));

        // Then
        let size = image.as_ref().map(|image| (image.size(0).width.0, image.size(0).height.0));
        assert_eq!((size, image.map_or(1, |image| image.frame_count())), (expected, 1));
    }

    #[rstest]
    #[case::in_the_text("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg'/%3E", true)]
    #[case::web("https://example.com/a.png", false)]
    #[case::other_text("data:text/plain,a", false)]
    fn given_address_without_a_file_when_loading_it_then_only_the_text_itself_is_read(
        #[case] address: &str,
        #[case] expected: bool,
    ) {
        // Given
        let drawings = SvgRenderer::new(Arc::new(()));

        // When
        let image = load(address, None, &drawings);

        // Then
        assert_eq!(image.is_some(), expected);
    }
}
