//! Pictures of a window, also when others cover it.

#![allow(unsafe_code, reason = "ScreenCaptureKit and CoreGraphics take pointers")]

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use block2::RcBlock;
use image::RgbaImage;
use kw_core::computer::{Code, Refusal};
use objc2::AnyThread as _;
use objc2::rc::Retained;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration, SCWindow,
};

const PATIENCE: Duration = Duration::from_secs(10);

/// Moves a value to the thread that waits for it.
struct Handed<T>(T);

// SAFETY: only for the objects below, which the documentation allows to use from any thread, and each is handed over
// once.
unsafe impl<T> Send for Handed<T> {}

fn failed(why: impl std::fmt::Display) -> Refusal {
    Refusal::new(Code::ScreenshotFailed, format!("macOS took no picture: {why}"))
}

fn wait<T>(answer: &Receiver<Result<Handed<T>, String>>) -> Result<T, Refusal> {
    let answer = answer.recv_timeout(PATIENCE).map_err(|_| failed("it took too long"))?;
    answer.map(|handed| handed.0).map_err(failed)
}

/// # Safety
///
/// `error` must be null or valid.
unsafe fn words(error: *mut NSError) -> String {
    // SAFETY: guaranteed by the caller.
    unsafe { error.as_ref() }
        .map_or_else(|| "no reason was given".to_owned(), |error| error.localizedDescription().to_string())
}

fn window(id: u64, is_own: bool) -> Result<Retained<SCWindow>, Refusal> {
    let (tell, told) = channel();
    let done = RcBlock::new(move |content: *mut SCShareableContent, error: *mut NSError| {
        // SAFETY: both are valid for the time of the call, or null.
        let content = unsafe { Retained::retain(content).ok_or_else(|| words(error)) };
        // Nobody listens any more when it took too long.
        let _ = tell.send(content.map(Handed));
    });
    // SAFETY: the block takes what the documentation says.
    unsafe {
        if is_own {
            // Needs no permission.
            SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&done);
        } else {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                true, false, &done,
            );
        }
    }
    let content = wait(&told)?;
    // SAFETY: only reads properties.
    let found = unsafe { content.windows() }.iter().find(|window| u64::from(unsafe { window.windowID() }) == id);
    found.ok_or_else(|| Refusal::new(Code::WindowStale, "the window no longer exists"))
}

pub(super) fn take(id: u64, is_own: bool) -> Result<RgbaImage, Refusal> {
    let window = window(id, is_own)?;
    // SAFETY: a valid window.
    let filter = unsafe { SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window) };
    // SAFETY: only reads properties.
    let (scale, frame) = unsafe { (f64::from(filter.pointPixelScale()), filter.contentRect()) };
    // SAFETY: a new object.
    let how = unsafe { SCStreamConfiguration::new() };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "sides of a window are small and positive"
    )]
    let side = |points: f64| (points * scale).round().clamp(1.0, 16384.0) as usize;
    // SAFETY: sets plain values.
    unsafe {
        how.setWidth(side(frame.size.width));
        how.setHeight(side(frame.size.height));
        how.setShowsCursor(false);
        // The picture starts where the window does, so places in it can be clicked.
        how.setIgnoreShadowsSingleWindow(true);
    }
    let (tell, told) = channel();
    let done = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        // SAFETY: both are valid for the time of the call, or null.
        let image = unsafe { image.as_ref().map(objc2_core_foundation::Type::retain).ok_or_else(|| words(error)) };
        // Nobody listens any more when it took too long.
        let _ = tell.send(image.map(Handed));
    });
    // SAFETY: the block takes what the documentation says.
    unsafe {
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(&filter, &how, Some(&done));
    }
    let image: CFRetained<CGImage> = wait(&told)?;
    pixels(&image)
}

fn pixels(image: &CGImage) -> Result<RgbaImage, Refusal> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    let side = |length: usize| u32::try_from(length).map_err(failed);
    let mut out = RgbaImage::new(side(width)?, side(height)?);
    let colours = CGColorSpace::new_device_rgb();
    let data = out.as_mut_ptr().cast();
    // SAFETY: the memory holds four bytes for each pixel, and lives longer than the context.
    let context = unsafe {
        CGBitmapContextCreate(
            data,
            width,
            height,
            8,
            width * 4,
            colours.as_deref(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    };
    let context = context.ok_or_else(|| failed("there is no memory for it"))?;
    #[allow(clippy::cast_precision_loss, reason = "sides of a picture are small")]
    let all =
        CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: width as f64, height: height as f64 } };
    CGContext::draw_image(Some(&context), all, Some(image));
    drop(context);
    Ok(out)
}
