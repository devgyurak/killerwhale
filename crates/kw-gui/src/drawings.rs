//! Drawings (SVG) that anybody may have made. What is drawn is what has been measured: gpui gets the drawing as it was
//! read here, without copies, fonts, or a size that could mean something else to it.

use std::sync::{Arc, LazyLock};

use gpui::{RenderImage, SvgRenderer, SvgSize};
use kw_core::svg::is_harmless;
use usvg::filter::{Filter, Kind};
use usvg::{Group, ImageHrefResolver, Node, Options, Paint, Path, Transform, Tree, WriteOptions, fontdb};

/// The largest text of a drawing.
const LARGEST: usize = 1024 * 1024;
/// Of the picture. More cannot be seen in the column of a text.
const MOST_PIXELS: f32 = 4_000_000.0;
/// Of all layers that exist at the same time. Each pixel takes four bytes.
const MOST_IN_LAYERS: f32 = 64_000_000.0;
/// Pixels that are painted, one after the other.
const MOST_PAINTED: f32 = 400_000_000.0;
/// What a point of a path costs, in pixels.
const POINT: f32 = 200.0;
/// What a line costs for each row of pixels that it crosses.
const ROW: f32 = 50.0;
/// What a step of a filter costs for each pixel.
const FILTER: f32 = 10.0;
/// Steps of a color that cost as much as painting the pixel.
const STEPS: usize = 8;
/// What a layer costs for each of its pixels: to clear it, to paint it on the one below, and to cut it.
const LAYER: f32 = 4.0;

static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// Counts what `resvg` does with a drawing.
struct Work {
    /// Of the largest layer. They end two pictures away from the edges.
    largest: f32,
    /// Of the rows of that layer.
    highest: f32,
    painted: f32,
}

/// None for what is refused. Needs a thread with a deep stack.
pub fn draw(text: &str, drawings: &SvgRenderer) -> Option<Arc<RenderImage>> {
    if text.len() > LARGEST || !is_harmless(text) {
        return None;
    }
    let nothing = ImageHrefResolver { resolve_data: Box::new(|_, _, _| None), resolve_string: Box::new(|_, _| None) };
    // Reading the fonts of the computer takes a moment.
    let fonts = if text.contains("text") { FONTS.clone() } else { Arc::default() };
    let options = Options { image_href_resolver: nothing, fontdb: fonts, ..Options::default() };
    let tree = Tree::from_str(text, &options).ok()?;
    let size = tree.size();
    // gpui draws each twice as large, for dense screens.
    let pixels = size.width() * 2.0 * size.height() * 2.0;
    let scale = (MOST_PIXELS / pixels).sqrt().min(1.0);
    let highest = size.height() * 2.0 * scale * 5.0;
    let mut work = Work { largest: pixels * scale * scale * 25.0, highest, painted: 0.0 };
    let all = Transform::from_scale(scale * 2.0, scale * 2.0);
    if work.layers_of(tree.root(), all, None)? > MOST_IN_LAYERS {
        return None;
    }
    let read = tree.to_string(&WriteOptions::default());
    drawings.render_parsed(&drawings.parse_svg(read.as_bytes()).ok()?, SvgSize::ScaleFactor(scale)).ok()
}

impl Work {
    fn paint(&mut self, pixels: f32) -> Option<()> {
        self.painted += pixels;
        (self.painted <= MOST_PAINTED).then_some(())
    }

    /// The pixels of the layers below a group that exist at the same time. In a clip path each is as large as the layer
    /// that is cut. None when it is too much work.
    fn layers_of(&mut self, group: &Group, transform: Transform, in_clip: Option<f32>) -> Option<f32> {
        let mut most = 0.0_f32;
        for node in group.children() {
            self.paint(POINT)?;
            let layers = match node {
                Node::Group(group) => self.group(group, transform.pre_concat(group.transform()), in_clip)?,
                Node::Path(path) => {
                    self.path(path, transform)?;
                    0.0
                }
                Node::Text(text) => self.layers_of(text.flattened(), transform, in_clip)?,
                Node::Image(_) => return None,
            };
            most = most.max(layers);
        }
        Some(most)
    }

    fn group(&mut self, group: &Group, transform: Transform, in_clip: Option<f32>) -> Option<f32> {
        if !group.should_isolate() {
            return self.layers_of(group, transform, in_clip);
        }
        let bounds = group.layer_bounding_box().transform(transform);
        let own = bounds.map_or(self.largest, |bounds| (bounds.width() + 5.0) * (bounds.height() + 5.0));
        // A filter of something that is turned gets a layer that holds all of the picture, turned back.
        let largest = if group.filters().is_empty() { self.largest } else { self.largest * 2.0 };
        let own = in_clip.unwrap_or_else(|| own.min(largest));
        self.paint(own * LAYER)?;
        let mut most = self.layers_of(group, transform, in_clip)?;
        for filter in group.filters() {
            // Each step keeps its picture until the last one is done.
            let steps = number(steps(filter)?);
            self.paint(own * steps * FILTER)?;
            most = most.max(own * (steps + 3.0));
        }
        let mut clip = group.clip_path();
        let mut held = 0.0;
        while let Some(path) = clip {
            held += own * 2.0;
            self.paint(own * LAYER)?;
            let inside = self.layers_of(path.root(), transform.pre_concat(path.transform()), Some(own))?;
            most = most.max(held + inside);
            clip = path.clip_path();
        }
        let mut mask = group.mask();
        held = 0.0;
        while let Some(own_mask) = mask {
            held += own * 2.0;
            self.paint(own * LAYER)?;
            most = most.max(held + self.layers_of(own_mask.root(), transform, None)?);
            mask = own_mask.mask();
        }
        Some(own + most)
    }

    fn path(&mut self, path: &Path, transform: Transform) -> Option<()> {
        let mut steps = 1;
        for paint in [path.fill().map(usvg::Fill::paint), path.stroke().map(usvg::Stroke::paint)].into_iter().flatten()
        {
            // Each pixel looks for its color among all steps.
            steps += match paint {
                Paint::Color(_) => 0,
                Paint::LinearGradient(gradient) => gradient.stops().len() / STEPS,
                Paint::RadialGradient(gradient) => gradient.stops().len() / STEPS,
                Paint::Pattern(_) => return None,
            };
        }
        let bounds = path.stroke_bounding_box().transform(transform);
        let pixels = bounds.map_or(self.largest, |bounds| bounds.width() * bounds.height());
        let points = number(path.data().points().len()) + dashes(path);
        let ends = path.data().points().windows(2);
        let rows = ends.map(|ends| {
            let (x, y) = (ends[1].x - ends[0].x, ends[1].y - ends[0].y);
            (transform.ky * x + transform.sy * y).abs().min(self.highest)
        });
        // A line with a width has two sides.
        let sides = if path.stroke().is_some() { 3.0 } else { 1.0 };
        let rows = rows.sum::<f32>() * sides;
        self.paint(pixels.min(self.largest) * number(steps) + points * POINT + rows * ROW)
    }
}

/// The pieces of a dashed line, or more. Each is a line of its own.
fn dashes(path: &Path) -> f32 {
    let Some(pieces) = path.stroke().and_then(usvg::Stroke::dasharray) else { return 0.0 };
    let way: f32 = path.data().points().windows(2).map(|ends| ends[0].distance(ends[1])).sum();
    way / pieces.iter().sum::<f32>() * number(pieces.len())
}

/// The pictures that a filter makes, one after the other. None when their cost depends on more than their size.
fn steps(filter: &Filter) -> Option<usize> {
    let steps = filter.primitives().iter().map(|step| match step.kind() {
        Kind::Blend(_)
        | Kind::ColorMatrix(_)
        | Kind::ComponentTransfer(_)
        | Kind::Composite(_)
        | Kind::Flood(_)
        | Kind::GaussianBlur(_)
        | Kind::Offset(_) => Some(1),
        Kind::DropShadow(_) => Some(3),
        Kind::Merge(merge) => Some(1 + merge.inputs().len()),
        _ => None,
    });
    steps.sum()
}

fn number(count: usize) -> f32 {
    const PART: usize = 1 << 16;
    let part = |count: usize| f32::from(u16::try_from(count).unwrap_or(u16::MAX));
    part(count / PART) * 65_536.0 + part(count % PART)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const LAYERS: usize = 62;

    fn svg(about: &str, content: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {about}>{content}</svg>"#)
    }

    fn size_of(text: String) -> Option<(i32, i32)> {
        let draw = move || draw(&text, &SvgRenderer::new(Arc::new(())));
        let thread = std::thread::Builder::new().stack_size(kw_core::markdown::STACK);
        let image = thread.spawn(draw).unwrap().join().unwrap();
        image.map(|image| (image.size(0).width.0, image.size(0).height.0))
    }

    /// The size is the one that is drawn, whatever the text says about it.
    #[rstest]
    #[case::badge(svg(r#"width="90" height="20""#, r##"<linearGradient id="g"><stop offset="0"/><stop offset="1"/></linearGradient><clipPath id="c"><rect width="90" height="20" rx="3"/></clipPath><g clip-path="url(#c)"><path fill="url(#g)" d="M0 0h90v20H0z"/><text x="9" y="14">build</text></g>"##), (180, 40))]
    #[case::arrow(svg(r#"width="90" height="20""#, r##"<marker id="m"><path d="M0 0L9 9"/></marker><path d="M0 0L50 9" stroke="red" stroke-dasharray="4 2" marker-end="url(#m)"/>"##), (180, 40))]
    #[case::small_layers(svg(r#"width="90" height="20""#, &format!("{}{}", r#"<g opacity=".5"><rect width="9" height="9"/>"#.repeat(LAYERS), "</g>".repeat(LAYERS))), (180, 40))]
    #[case::shadow(svg(r#"width="90" height="20""#, r##"<filter id="f"><feDropShadow dy="2" stdDeviation="2"/></filter><g filter="url(#f)"><rect width="50" height="9"/></g>"##), (180, 40))]
    #[case::unit_after_a_blank(svg(r#"width="10 px" height="10 px" viewBox="0 0 1500 1500""#, ""), (2000, 2000))]
    #[case::size_of_the_content(svg("", r#"<rect width="1500" height="1500"/>"#), (2000, 2000))]
    #[case::numbers_without_a_blank(svg(r#"viewBox="0-0 1500 1500""#, ""), (2000, 2000))]
    #[case::huge(svg(r#"width="80000" height="80000""#, ""), (2000, 2000))]
    fn given_drawing_when_drawing_it_then_it_is_no_larger_than_can_be_seen(
        #[case] text: String,
        #[case] expected: (i32, i32),
    ) {
        // Given
        let drawing = text;

        // When
        let size = size_of(drawing);

        // Then
        assert_eq!(size, Some(expected));
    }

    #[rstest]
    #[case::large_layers(svg(r#"width="1000" height="1000""#, &format!("{}{}", r#"<g opacity=".5"><rect x="-9999" y="-9999" width="29999" height="29999"/>"#.repeat(LAYERS), "</g>".repeat(LAYERS))))]
    #[case::layers_as_large_as_the_picture(svg(r#"width="1000" height="1000""#, &format!("{}{}", r#"<g opacity=".5"><rect width="1000" height="1000"/>"#.repeat(17), "</g>".repeat(17))))]
    #[case::large_layers_side_by_side(svg(r#"width="1000" height="1000""#, &r#"<g opacity=".5"><rect x="-9999" y="-9999" width="29999" height="29999"/><rect width="1" height="1"/></g>"#.repeat(LAYERS)))]
    #[case::masks_of_masks(svg(r#"width="1000" height="1000""#, &format!(r##"{}<g mask="url(#m0)"><rect x="-9999" y="-9999" width="29999" height="29999"/></g>"##, (0..30).map(|mask| format!(r##"<mask id="m{mask}" mask="url(#m{})" maskUnits="userSpaceOnUse" x="-9999" y="-9999" width="29999" height="29999"><rect width="99" height="99"/></mask>"##, mask + 1)).collect::<String>())))]
    #[case::large_shapes(svg(r#"width="1000" height="1000""#, &r#"<rect width="1000" height="1000"/>"#.repeat(2_000)))]
    #[case::tiny_dashes(svg(
        r#"width="1000" height="1000""#,
        r#"<path d="M0 0H1000" stroke="red" stroke-dasharray=".0001"/>"#
    ))]
    #[case::colors(svg(r#"width="1000" height="1000""#, &format!(r##"<linearGradient id="g">{}</linearGradient>{}"##, (0..200).map(|step| format!(r#"<stop offset="{}"/>"#, f64::from(step) / 200.0)).collect::<String>(), r##"<rect width="1000" height="1000" fill="url(#g)"/>"##.repeat(5))))]
    #[case::blurs(svg(r#"width="1000" height="1000""#, &format!(r##"<filter id="f"><feGaussianBlur stdDeviation="9"/></filter>{}"##, r##"<rect width="1000" height="1000" filter="url(#f)"/>"##.repeat(9))))]
    #[case::steps_of_a_filter(svg(r#"width="1000" height="1000""#, &format!(r##"<filter id="f" x="0" y="0" width="1" height="1">{}</filter><rect width="700" height="700" filter="url(#f)"/>"##, "<feOffset/>".repeat(25))))]
    #[case::lines_from_top_to_bottom(svg(r#"width="1000" height="1000""#, &format!(r#"<path d="M0 0{}"/>"#, "l1 1000l1-1000".repeat(2_500))))]
    fn given_drawing_that_would_use_up_the_memory_or_the_time_when_drawing_it_then_it_is_refused(#[case] text: String) {
        // Given
        let drawing = text;

        // When
        let size = size_of(drawing);

        // Then
        assert_eq!(size, None);
    }
}
