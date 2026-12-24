//! Pictures of windows, small enough for a model to look at.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageEncoder as _, RgbaImage};
use kw_core::computer::{Code, Picture, PictureFormat, PictureWish, Refusal};

const MOST_BYTES: usize = 900 * 1024;
/// The longest side of a picture, unless the caller wants another one.
const LONGEST_EDGE: u32 = 1280;
/// How much smaller each try is, and where to stop: text is hard to read below that.
const STEP: f64 = 0.85;
const SMALLEST: f64 = 0.25;
const JPEG_QUALITY: u8 = 80;

fn failed(why: impl std::fmt::Display) -> Refusal {
    Refusal::new(Code::ScreenshotFailed, format!("the picture could not be written: {why}"))
}

fn encode(image: &RgbaImage, format: PictureFormat) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::new();
    let done = match format {
        PictureFormat::Png => {
            PngEncoder::new(&mut out).write_image(image, image.width(), image.height(), image::ExtendedColorType::Rgba8)
        }
        PictureFormat::Jpeg => {
            let image = DynamicImage::ImageRgba8(image.clone()).into_rgb8();
            JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&image)
        }
    };
    done.map_err(failed)?;
    Ok(out)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "sides of a picture are small and positive")]
fn shrink(image: &RgbaImage, factor: f64) -> RgbaImage {
    let side = |length: u32| (f64::from(length) * factor).round().max(1.0) as u32;
    imageops::resize(image, side(image.width()), side(image.height()), FilterType::Triangle)
}

/// Writes a picture that nobody else may read. `points` is the width of the window on the screen.
pub(crate) fn save(image: &RgbaImage, points: f64, wish: PictureWish, file: &Path) -> Result<Picture, Refusal> {
    if image.width() == 0 || image.height() == 0 || points <= 0.0 {
        return Err(Refusal::new(Code::ScreenshotFailed, "the window has no size"));
    }
    let own_scale = f64::from(image.width()) / points;
    let longest = f64::from(image.width().max(image.height()));
    let edge = f64::from(wish.longest_edge.unwrap_or(LONGEST_EDGE)) / longest;
    let mut factor = edge.min(wish.scale.unwrap_or(f64::INFINITY) / own_scale).min(1.0);
    let (image, bytes) = loop {
        let smaller = if factor < 1.0 { shrink(image, factor) } else { image.clone() };
        let bytes = encode(&smaller, wish.format)?;
        if bytes.len() <= MOST_BYTES || factor * STEP < SMALLEST {
            break (smaller, bytes);
        }
        factor *= STEP;
    };
    if bytes.len() > MOST_BYTES {
        return Err(Refusal::new(Code::ScreenshotFailed, "the picture is too big; ask for a JPEG or a smaller edge"));
    }
    let mut out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(file).map_err(failed)?;
    out.write_all(&bytes).map_err(failed)?;
    let (width, height) = image.dimensions();
    Ok(Picture { path: file.to_owned(), format: wish.format, width, height, scale: f64::from(width) / points })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    /// Every pixel is another colour, so it can hardly be compressed.
    fn noise(width: u32, height: u32) -> RgbaImage {
        let mut state = 7_u32;
        RgbaImage::from_fn(width, height, |_, _| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = state.to_be_bytes();
            image::Rgba([a, b, c, 255])
        })
    }

    fn saved(image: &RgbaImage, points: f64, wish: PictureWish) -> (Picture, u64) {
        let folder = tempfile::tempdir().unwrap();
        let picture = save(image, points, wish, &folder.path().join("one")).unwrap();
        let length = std::fs::metadata(&picture.path).unwrap().len();
        (picture, length)
    }

    #[rstest]
    #[case::small(400, 200, 400.0, None, None, (400, 200, 1.0))]
    #[case::two_pixels_per_point(800, 400, 400.0, None, None, (800, 400, 2.0))]
    #[case::wide(2560, 1440, 1280.0, None, None, (1280, 720, 1.0))]
    #[case::one_pixel_per_point_is_enough(800, 400, 400.0, Some(1.0), None, (400, 200, 1.0))]
    #[case::short_edge(800, 400, 400.0, None, Some(200), (200, 100, 0.5))]
    #[case::never_bigger(400, 200, 400.0, Some(3.0), Some(4000), (400, 200, 1.0))]
    fn given_window_when_saving_its_picture_then_it_has_the_size_that_was_asked_for(
        #[case] width: u32,
        #[case] height: u32,
        #[case] points: f64,
        #[case] scale: Option<f64>,
        #[case] longest_edge: Option<u32>,
        #[case] expected: (u32, u32, f64),
    ) {
        // Given
        let image = RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        // When
        let (picture, _) = saved(&image, points, PictureWish { scale, longest_edge, ..PictureWish::default() });
        // Then
        assert_eq!((picture.width, picture.height, picture.scale), expected);
    }

    #[test]
    fn given_picture_that_compresses_badly_when_saving_then_it_is_made_smaller_until_it_fits() {
        // Given
        let image = noise(1000, 800);
        // When
        let (picture, length) = saved(&image, 1000.0, PictureWish::default());
        // Then
        assert!(length <= 900 * 1024, "{length}");
        assert!((250..1000).contains(&picture.width), "{picture:?}");
    }

    #[test]
    fn given_picture_when_saving_then_only_the_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt as _;
        // Given
        let folder = tempfile::tempdir().unwrap();
        let (image, file) = (noise(20, 20), folder.path().join("one.jpg"));
        // When
        let wish = PictureWish { format: PictureFormat::Jpeg, ..PictureWish::default() };
        save(&image, 20.0, wish, &file).unwrap();
        // Then
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read(&file).unwrap()[..2], [0xFF, 0xD8]);
    }
}
