//! Drawings of others, drawn by the program itself in a process of its own.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use kw_gui::drawings::{dense, draw, draw_within};
use rstest::rstest;

fn svg(about: &str, content: &str) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {about}>{content}</svg>"#)
}

fn small(content: &str) -> String {
    svg(r#"width="90" height="20""#, content)
}

fn size_of(text: &str) -> Option<(u32, u32)> {
    draw(text.as_bytes(), Path::new(env!("CARGO_BIN_EXE_killerwhale"))).map(|image| image.dimensions())
}

#[rstest]
#[case::badge(small(r##"<linearGradient id="g"><stop offset="0"/><stop offset="1"/></linearGradient><clipPath id="c"><rect width="90" height="20" rx="3"/></clipPath><g clip-path="url(#c)"><path fill="url(#g)" d="M0 0h90v20H0z"/><text x="9" y="14">build</text></g>"##), (180, 40))]
#[case::arrow(small(r##"<marker id="m"><path d="M0 0L9 9"/></marker><path d="M0 0L50 9" stroke="red" stroke-dasharray="4 2" marker-end="url(#m)"/>"##), (180, 40))]
#[case::shadow(small(r##"<filter id="f"><feDropShadow dy="2" stdDeviation="2"/></filter><g filter="url(#f)"><rect width="50" height="9"/></g>"##), (180, 40))]
#[case::pattern(small(r##"<pattern id="p" width="9" height="9"><path d="M0 0h4v4"/></pattern><rect width="50" height="9" fill="url(#p)"/>"##), (180, 40))]
#[case::picture_that_is_left_out(small(r#"<image href="/etc/a.png" width="9" height="9"/>"#), (180, 40))]
#[case::size_of_the_content(svg("", r#"<rect width="1500" height="1500"/>"#), (2000, 2000))]
#[case::huge(svg(r#"width="80000" height="80000""#, ""), (2000, 2000))]
fn given_drawing_when_drawing_it_then_it_is_no_larger_than_can_be_seen(
    #[case] text: String,
    #[case] expected: (u32, u32),
) {
    // Given
    let drawing = text;

    // When
    let size = size_of(&drawing);

    // Then
    assert_eq!(size, Some(expected));
}

#[test]
fn given_drawing_when_drawing_it_then_the_pixels_are_what_the_graphics_card_wants() {
    // Given
    let red = small(r##"<rect width="90" height="20" fill="#fa0a14"/>"##);

    // When
    let image = draw(red.as_bytes(), Path::new(env!("CARGO_BIN_EXE_killerwhale"))).unwrap();

    // Then
    assert_eq!(image.get_pixel(50, 20).0, [20, 10, 250, 255]);
}

/// Such as the logo in a badge.
#[rstest]
#[case::drawing("data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='90'%20height='20'%3E%3Cpath%20fill='%23fa0a14'%20d='M0%200h90v20H0z'/%3E%3C/svg%3E", [20, 10, 250, 255])]
#[case::file_that_a_drawing_in_it_names("data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='90'%20height='20'%3E%3Cimage%20width='90'%20height='20'%20href='SECRET'/%3E%3C/svg%3E", [0, 0, 0, 0])]
fn given_picture_in_a_drawing_when_drawing_it_then_only_what_is_in_the_drawing_is_seen(
    #[case] address: &str,
    #[case] expected: [u8; 4],
) {
    // Given
    let folder = tempfile::tempdir().unwrap();
    let secret = folder.path().join("secret.png");
    image::RgbImage::from_pixel(90, 20, image::Rgb([250, 0, 0])).save(&secret).unwrap();
    let address = address.replace("SECRET", secret.to_str().unwrap());
    let drawing = small(&format!(r#"<image width="90" height="20" href="{address}"/>"#));

    // When
    let image = draw(drawing.as_bytes(), Path::new(env!("CARGO_BIN_EXE_killerwhale"))).unwrap();

    // Then
    assert_eq!(image.get_pixel(50, 20).0, expected);
}

/// Seen through half of the pixels of a line, which are not mixed with those beside them.
#[test]
fn given_pixels_of_a_drawing_when_making_a_picture_then_each_of_them_stays() {
    // Given
    let pixels =
        image::RgbaImage::from_fn(31, 7, |x, y| image::Rgba([(x * 8) as u8, (y * 30) as u8, (x % 2 * 250) as u8, 255]));

    // When
    let image = dense(pixels.clone()).unwrap();

    // Then
    assert_eq!((image.size(0).width.0, image.size(0).height.0), (31, 7));
    assert_eq!(image.as_bytes(0), Some(pixels.as_raw().as_slice()));
}

/// Copies of copies in markers, one after the other. A few hundred bytes for gigabytes.
fn markers() -> String {
    let line = "h1".repeat(8);
    let marker = |level: usize| {
        format!(r##"<marker id="m{level}"><path d="M0 0{line}" marker-mid="url(#m{})"/></marker>"##, level + 1)
    };
    let markers: String = (0..9).map(marker).collect();
    small(&format!(
        r##"{markers}<marker id="m9"><path d="M0 0h1"/></marker><path d="M0 0{line}" marker-mid="url(#m0)"/>"##
    ))
}

/// All of these would take minutes, or tens of gigabytes. The process that draws ends itself instead.
#[rstest]
#[case::markers_in_markers(markers())]
#[case::entities(format!(r#"<!DOCTYPE svg [<!ENTITY a "{}">]>{}"#, "w".repeat(100_000), small(&format!("<desc>{}</desc>", "&a;".repeat(100_000)))))]
#[case::rule_that_looks_everywhere(small(&format!("<style>x {}path{{fill:red}}</style>{}<path/>{}", "g ".repeat(30), "<g>".repeat(100), "</g>".repeat(100))))]
#[case::large_layers(svg(r#"width="1000" height="1000""#, &format!("{}{}", r#"<g opacity=".5"><rect x="-9999" y="-9999" width="29999" height="29999"/>"#.repeat(62), "</g>".repeat(62))))]
#[case::deep(small(&format!("{}{}", "<g>".repeat(90_000), "</g>".repeat(90_000))))]
#[case::no_drawing("<svg".into())]
fn given_drawing_that_needs_too_much_when_drawing_it_then_there_is_none(#[case] text: String) {
    // Given
    let drawing = text;

    // When
    let start = Instant::now();
    let size = size_of(&drawing);

    // Then
    assert_eq!(size, None);
    // It would take 30 seconds without the limit for work.
    assert!(start.elapsed() < Duration::from_secs(25));
}

#[rstest]
#[case::missing("/nowhere/killerwhale")]
#[case::says_nothing("/usr/bin/true")]
#[case::says_something_else("/bin/echo")]
#[case::never_ends_to_say_something("/usr/bin/yes")]
fn given_program_that_does_not_draw_when_drawing_then_there_is_no_picture(#[case] painter: &str) {
    // Given
    let drawing = small("");

    // When
    let image = draw(drawing.as_bytes(), Path::new(painter));

    // Then
    assert!(image.is_none());
}

#[test]
fn given_program_that_does_nothing_when_drawing_then_nobody_waits_for_it_forever() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let painter = dir.path().join("painter");
    std::fs::write(&painter, "#!/bin/sh\nexec /bin/sleep 60\n").unwrap();
    std::fs::set_permissions(&painter, std::fs::Permissions::from_mode(0o700)).unwrap();

    // When
    let start = Instant::now();
    let image = draw_within(small("").as_bytes(), &painter, Duration::from_secs(1));

    // Then
    assert!(image.is_none());
    assert!(start.elapsed() < Duration::from_secs(30));
}

/// On Linux a process begins with the largest size of the one that has started it.
#[test]
fn given_window_that_has_much_memory_when_drawing_then_only_the_drawing_counts() {
    // Given
    let pictures = vec![1_u8; 600 * 1024 * 1024];

    // When
    let size = size_of(&small(""));

    // Then
    assert_eq!((size, pictures.last()), (Some((180, 40)), Some(&1)));
}
