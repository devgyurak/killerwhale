//! Lines, blocks, and other characters that have to fill their cell, drawn by us.
//!
//! Fonts draw them for their own height of a line, which leaves gaps between rows or cuts something off. Where lines
//! meet, they are joined as Ghostty does it.

use std::ops::Range;

/// A part of a character, in pixels of the screen from the upper left corner of its cell.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Fill {
        x: Range<f32>,
        y: Range<f32>,
        /// How much of the color there is.
        strength: f32,
    },
    /// Filled, or only a line of this width.
    Path { start: Place, steps: Vec<Step>, line: Option<f32> },
}

pub type Place = (f32, f32);

impl Shape {
    /// The same this far to the right, in units of which each has `scale` pixels of the screen.
    #[must_use]
    pub fn moved(self, right: f32, scale: f32) -> Self {
        let at = |(x, y): Place| ((x + right) / scale, y / scale);
        match self {
            Self::Fill { x, y, strength } => {
                let ((left, top), (right, bottom)) = (at((x.start, y.start)), at((x.end, y.end)));
                Self::Fill { x: left..right, y: top..bottom, strength }
            }
            Self::Path { start, steps, line } => {
                let step = |step| match step {
                    Step::Line(to) => Step::Line(at(to)),
                    Step::Curve(one, two, to) => Step::Curve(at(one), at(two), at(to)),
                };
                let steps = steps.into_iter().map(step).collect();
                Self::Path { start: at(start), steps, line: line.map(|width| width / scale) }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Line(Place),
    /// With two points that pull at it.
    Curve(Place, Place, Place),
}

/// How wide the lines are that lead from the middle up, right, down, and left, from the lowest bits: none, light, heavy,
/// or double. Zero for characters that are something else.
#[rustfmt::skip]
const LINES: [u8; 128] = [
    0x44, 0x88, 0x11, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x18, 0x24, 0x28,
    0x50, 0x90, 0x60, 0xa0, 0x05, 0x09, 0x06, 0x0a, 0x41, 0x81, 0x42, 0x82, 0x15, 0x19, 0x16, 0x25,
    0x26, 0x1a, 0x29, 0x2a, 0x51, 0x91, 0x52, 0x61, 0x62, 0x92, 0xa1, 0xa2, 0x54, 0x94, 0x58, 0x98,
    0x64, 0xa4, 0x68, 0xa8, 0x45, 0x85, 0x49, 0x89, 0x46, 0x86, 0x4a, 0x8a, 0x55, 0x95, 0x59, 0x99,
    0x56, 0x65, 0x66, 0x96, 0x5a, 0xa5, 0x69, 0x9a, 0xa9, 0xa6, 0x6a, 0xaa, 0x00, 0x00, 0x00, 0x00,
    0xcc, 0x33, 0x1c, 0x34, 0x3c, 0xd0, 0x70, 0xf0, 0x0d, 0x07, 0x0f, 0xc1, 0x43, 0xc3, 0x1d, 0x37,
    0x3f, 0xd1, 0x73, 0xf3, 0xdc, 0x74, 0xfc, 0xcd, 0x47, 0xcf, 0xdd, 0x77, 0xff, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x40, 0x01, 0x04, 0x10, 0x80, 0x02, 0x08, 0x20, 0x48, 0x21, 0x84, 0x12,
];

const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;
/// How far the points are that make a curve a part of a circle.
const ROUND: f32 = 0.552_284_8;

/// Is it one of those that we draw?
pub fn is_drawn(letter: char) -> bool {
    matches!(letter, '\u{2500}'..='\u{259f}' | '\u{2800}'..='\u{28ff}' | '\u{e0b0}'..='\u{e0bf}' | '\u{1fb00}'..='\u{1fb3b}')
}

/// Next to each other they are the same as one that is longer.
pub fn can_stretch(letter: char) -> bool {
    matches!(letter, '\u{2500}' | '\u{2501}' | '\u{2550}' | '\u{2580}'..='\u{2588}' | '\u{2591}'..='\u{2594}')
}

/// Where the lines of one direction are, across it.
struct Across {
    light: (f32, f32),
    heavy: (f32, f32),
    /// Both lines and what is between them.
    double: (f32, f32),
}

impl Across {
    fn new(length: f32, line: f32) -> Self {
        let centered = |width: f32| {
            let start = ((length - width) / 2.0).floor().max(0.0);
            (start, start + width)
        };
        let light = centered(line);
        Self { light, heavy: centered(line * 2.0), double: ((light.0 - line).max(0.0), light.1 + line) }
    }
}

fn fill(x: Range<f32>, y: Range<f32>) -> Shape {
    Shape::Fill { x, y, strength: 1.0 }
}

/// What `letter` looks like in a cell of this size, with a light line of this width. Nothing when it is not drawn by us.
pub fn shapes(letter: char, width: f32, height: f32, line: f32) -> Vec<Shape> {
    let code = u32::from(letter);
    match code {
        0x2504..=0x250b | 0x254c..=0x254f => dashes(code, width, height, line),
        0x256d..=0x2573 => curves(code, width, height, line),
        0x2500..=0x257f => {
            let index = usize::try_from(code - 0x2500).unwrap_or(0);
            lines(LINES.get(index).copied().unwrap_or(0), width, height, line)
        }
        0x2580..=0x259f => blocks(code, width, height),
        0x2800..=0x28ff => dots(code - 0x2800, width, height),
        0xe0b0..=0xe0bf => arrows(code, width, height, line),
        0x1fb00..=0x1fb3b => sixths(code - 0x1fb00, width, height),
        _ => Vec::new(),
    }
}

fn lines(all: u8, width: f32, height: f32, line: f32) -> Vec<Shape> {
    let arm = |index: u8| (all >> (index * 2)) & 3;
    let (up, right, down, left) = (arm(0), arm(1), arm(2), arm(3));
    let (rows, columns) = (Across::new(height, line), Across::new(width, line));
    // Where a line ends that comes from above or from the left. For the others both sides change places.
    let end = |own: u8, opposite: u8, one: u8, other: u8, across: &Across, is_first: bool| {
        let far = |(low, high): (f32, f32)| if is_first { high } else { low };
        let near = |(low, high): (f32, f32)| if is_first { low } else { high };
        if one == HEAVY || other == HEAVY {
            far(across.heavy)
        } else if one != other || own == opposite {
            far(if one == DOUBLE || other == DOUBLE { across.double } else { across.light })
        } else if one == 0 {
            far(across.light)
        } else {
            near(across.light)
        }
    };
    let mut all = Vec::new();
    // Both lines of a double one end at different places when one of them goes round a corner.
    let mut vertical = |own: u8, end: f32, turn: f32, is_first: bool| {
        let y = |end: f32| if is_first { 0.0..end } else { end..height };
        let turned = |side: u8| y(if side == DOUBLE { turn } else { end });
        match own {
            0 => {}
            DOUBLE => all.extend([
                fill(columns.double.0..columns.light.0, turned(left)),
                fill(columns.light.1..columns.double.1, turned(right)),
            ]),
            HEAVY => all.push(fill(columns.heavy.0..columns.heavy.1, y(end))),
            _ => all.push(fill(columns.light.0..columns.light.1, y(end))),
        }
    };
    vertical(up, end(up, down, left, right, &rows, true), rows.light.0, true);
    vertical(down, end(down, up, left, right, &rows, false), rows.light.1, false);
    let mut horizontal = |own: u8, end: f32, turn: f32, is_first: bool| {
        let x = |end: f32| if is_first { 0.0..end } else { end..width };
        let turned = |side: u8| x(if side == DOUBLE { turn } else { end });
        match own {
            0 => {}
            DOUBLE => all.extend([
                fill(turned(up), rows.double.0..rows.light.0),
                fill(turned(down), rows.light.1..rows.double.1),
            ]),
            HEAVY => all.push(fill(x(end), rows.heavy.0..rows.heavy.1)),
            _ => all.push(fill(x(end), rows.light.0..rows.light.1)),
        }
    };
    horizontal(left, end(left, right, up, down, &columns, true), columns.light.0, true);
    horizontal(right, end(right, left, up, down, &columns, false), columns.light.1, false);
    all
}

fn dashes(code: u32, width: f32, height: f32, line: f32) -> Vec<Shape> {
    let count: u8 = match code {
        0x2504..=0x2507 => 3,
        0x2508..=0x250b => 4,
        _ => 2,
    };
    let is_vertical = code & 2 != 0;
    let (length, side) = if is_vertical { (height, width) } else { (width, height) };
    let across = Across::new(side, line);
    let (low, high) = if code & 1 == 0 { across.light } else { across.heavy };
    let slot = length / f32::from(count);
    let gap = (slot / 3.0).round().max(1.0);
    let part = |index: u8| {
        let start = (slot * f32::from(index) + gap / 2.0).floor();
        let end = (slot * f32::from(index + 1) - gap / 2.0).floor().max(start + 1.0);
        if is_vertical { fill(low..high, start..end) } else { fill(start..end, low..high) }
    };
    (0..count).map(part).collect()
}

fn curves(code: u32, width: f32, height: f32, line: f32) -> Vec<Shape> {
    let stroke = |start, steps| Shape::Path { start, steps, line: Some(line) };
    let rising = stroke((0.0, height), vec![Step::Line((width, 0.0))]);
    let falling = stroke((0.0, 0.0), vec![Step::Line((width, height))]);
    let (to_right, to_bottom) = match code {
        0x256d => (true, true),
        0x256e => (false, true),
        0x256f => (false, false),
        0x2570 => (true, false),
        0x2571 => return vec![rising],
        0x2572 => return vec![falling],
        _ => return vec![rising, falling],
    };
    // Goes on in the middle of the straight lines of the neighbors.
    let (x, y) = (Across::new(width, line).light.0 + line / 2.0, Across::new(height, line).light.0 + line / 2.0);
    let (side, end) = (if to_right { width } else { 0.0 }, if to_bottom { height } else { 0.0 });
    let radius = (side - x).abs().min((end - y).abs());
    let (right, down) = (radius.copysign(side - x), radius.copysign(end - y));
    let pull = 1.0 - ROUND;
    vec![stroke(
        (x, end),
        vec![
            Step::Line((x, y + down)),
            Step::Curve((x, y + down * pull), (x + right * pull, y), (x + right, y)),
            Step::Line((side, y)),
        ],
    )]
}

fn blocks(code: u32, width: f32, height: f32) -> Vec<Shape> {
    let part = |length: f32, eighths: u32| {
        #[expect(clippy::cast_precision_loss, reason = "at most eight")]
        let part = eighths as f32 / 8.0;
        (length * part).round()
    };
    let (middle, half) = (part(width, 4), part(height, 4));
    let shade = |strength| vec![Shape::Fill { x: 0.0..width, y: 0.0..height, strength }];
    let quarters = |upper_left: bool, upper_right: bool, lower_left: bool, lower_right: bool| {
        let all = [
            (upper_left, fill(0.0..middle, 0.0..half)),
            (upper_right, fill(middle..width, 0.0..half)),
            (lower_left, fill(0.0..middle, half..height)),
            (lower_right, fill(middle..width, half..height)),
        ];
        all.into_iter().filter(|(is_there, _)| *is_there).map(|(_, shape)| shape).collect()
    };
    match code {
        0x2580 => vec![fill(0.0..width, 0.0..half)],
        0x2581..=0x2588 => vec![fill(0.0..width, height - part(height, code - 0x2580)..height)],
        0x2589..=0x258f => vec![fill(0.0..part(width, 0x2590 - code), 0.0..height)],
        0x2590 => vec![fill(middle..width, 0.0..height)],
        0x2591 => shade(0.25),
        0x2592 => shade(0.5),
        0x2593 => shade(0.75),
        0x2594 => vec![fill(0.0..width, 0.0..part(height, 1).max(1.0))],
        0x2595 => vec![fill(width - part(width, 1).max(1.0)..width, 0.0..height)],
        0x2596 => quarters(false, false, true, false),
        0x2597 => quarters(false, false, false, true),
        0x2598 => quarters(true, false, false, false),
        0x2599 => quarters(true, false, true, true),
        0x259a => quarters(true, false, false, true),
        0x259b => quarters(true, true, true, false),
        0x259c => quarters(true, true, false, true),
        0x259d => quarters(false, true, false, false),
        0x259e => quarters(false, true, true, false),
        _ => quarters(false, true, true, true),
    }
}

/// Braille, which programs draw graphs with.
fn dots(bits: u32, width: f32, height: f32) -> Vec<Shape> {
    const PLACES: [(f32, f32); 8] =
        [(0.0, 0.0), (0.0, 1.0), (0.0, 2.0), (1.0, 0.0), (1.0, 1.0), (1.0, 2.0), (0.0, 3.0), (1.0, 3.0)];
    let size = (width / 4.0).min(height / 8.0).round().max(1.0);
    let at = |index: f32, count: f32, length: f32| (length * (index + 0.5) / count - size / 2.0).floor();
    let set = PLACES.iter().enumerate().filter(|(index, _)| bits >> index & 1 == 1);
    set.map(|(_, (column, row))| {
        let (x, y) = (at(*column, 2.0, width), at(*row, 4.0, height));
        fill(x..x + size, y..y + size)
    })
    .collect()
}

/// The ends of the parts of a status line, which Powerline has introduced.
fn arrows(code: u32, width: f32, height: f32, line: f32) -> Vec<Shape> {
    // Every second one is only the line.
    let line = (code & 1 == 1).then_some(line);
    let middle = height / 2.0;
    let path = |start: Place, steps: Vec<Step>| vec![Shape::Path { start, steps, line }];
    let triangle = |a: Place, b: Place, c: Place| path(a, vec![Step::Line(b), Step::Line(c)]);
    // Only the slope, without the sides of the cell.
    let corner =
        |a: Place, b: Place, c: Place| if line.is_some() { path(a, vec![Step::Line(c)]) } else { triangle(a, b, c) };
    let bow = |from: f32, to: f32| {
        let (reach, half) = ((to - from) * ROUND, middle * ROUND);
        let tip = (to, middle);
        path(
            (from, 0.0),
            vec![
                Step::Curve((from + reach, 0.0), (to, middle - half), tip),
                Step::Curve((to, middle + half), (from + reach, height), (from, height)),
            ],
        )
    };
    match code {
        0xe0b0 | 0xe0b1 => triangle((0.0, 0.0), (width, middle), (0.0, height)),
        0xe0b2 | 0xe0b3 => triangle((width, 0.0), (0.0, middle), (width, height)),
        0xe0b4 | 0xe0b5 => bow(0.0, width),
        0xe0b6 | 0xe0b7 => bow(width, 0.0),
        0xe0b8 | 0xe0b9 => corner((0.0, 0.0), (0.0, height), (width, height)),
        0xe0ba | 0xe0bb => corner((width, 0.0), (width, height), (0.0, height)),
        0xe0bc | 0xe0bd => corner((width, 0.0), (0.0, 0.0), (0.0, height)),
        _ => corner((0.0, 0.0), (width, 0.0), (width, height)),
    }
}

/// Two columns and three rows, each filled or not. The halves and the whole block are among the other blocks.
fn sixths(index: u32, width: f32, height: f32) -> Vec<Shape> {
    let bits = index + 1;
    let bits = bits + u32::from(bits >= 0b01_01_01);
    let bits = bits + u32::from(bits >= 0b10_10_10);
    let (middle, third) = ((width / 2.0).round(), (height / 3.0).round());
    let columns = [0.0..middle, middle..width];
    let rows = [0.0..third, third..height - third, height - third..height];
    let all = rows.iter().flat_map(|y| columns.iter().map(|x| fill(x.clone(), y.clone())));
    all.enumerate().filter(|(index, _)| bits >> index & 1 == 1).map(|(_, shape)| shape).collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    /// The cell as rows of points, `#` where something is.
    fn picture(letter: char, width: u8, height: u8) -> Vec<String> {
        let all = shapes(letter, width.into(), height.into(), 1.0);
        let is_in = |range: &Range<f32>, at: u8| range.contains(&(f32::from(at) + 0.5));
        let point = |x: u8, y: u8| {
            let is_set =
                all.iter().any(|shape| matches!(shape, Shape::Fill { x: a, y: b, .. } if is_in(a, x) && is_in(b, y)));
            if is_set { '#' } else { '.' }
        };
        (0..height).map(|y| (0..width).map(|x| point(x, y)).collect()).collect()
    }

    #[rstest]
    #[case::cross('\u{253c}', &["..#..", "..#..", "#####", "..#..", "..#.."])]
    #[case::corner('\u{250c}', &[".....", ".....", "..###", "..#..", "..#.."])]
    #[case::end('\u{2574}', &[".....", ".....", "###..", ".....", "....."])]
    #[case::double('\u{2550}', &[".....", "#####", ".....", "#####", "....."])]
    #[case::double_corner('\u{2554}', &[".....", ".####", ".#...", ".#.##", ".#.#."])]
    #[case::double_cross('\u{256c}', &[".#.#.", "##.##", ".....", "##.##", ".#.#."])]
    #[case::double_beside_light('\u{255e}', &["..#..", "..###", "..#..", "..###", "..#.."])]
    #[case::light_through_double('\u{256b}', &[".#.#.", ".#.#.", "#####", ".#.#.", ".#.#."])]
    fn given_lines_that_meet_when_drawing_then_they_are_joined_without_ends_that_stand_out(
        #[case] letter: char,
        #[case] expected: &[&str],
    ) {
        // Given
        let size = 5;

        // When
        let drawn = picture(letter, size, size);

        // Then
        assert_eq!(drawn, expected);
    }

    #[rstest]
    #[case::lower_quarter('\u{2582}', &["....", "....", "....", "....", "....", "....", "####", "####"])]
    #[case::left_quarter('\u{258e}', &["#...", "#...", "#...", "#...", "#...", "#...", "#...", "#..."])]
    #[case::two_corners('\u{259a}', &["##..", "##..", "##..", "##..", "..##", "..##", "..##", "..##"])]
    #[case::braille('\u{28c1}', &["#...", "....", "....", "....", "....", "....", "#.#.", "...."])]
    #[case::sixths('\u{1fb00}', &["##..", "##..", "##..", "....", "....", "....", "....", "...."])]
    #[case::sixths_after_the_left_half('\u{1fb14}', &["..##", "..##", "..##", "##..", "##..", "##..", "##..", "##.."])]
    fn given_blocks_when_drawing_then_the_right_parts_of_the_cell_are_filled(
        #[case] letter: char,
        #[case] expected: &[&str],
    ) {
        // Given
        let (width, height) = (4, 8);

        // When
        let drawn = picture(letter, width, height);

        // Then
        assert_eq!(drawn, expected);
    }

    fn is_inside(shape: &Shape, width: f32, height: f32) -> bool {
        let is_part =
            |range: &Range<f32>, length: f32| range.start >= 0.0 && range.start < range.end && range.end <= length;
        match shape {
            Shape::Fill { x, y, .. } => is_part(x, width) && is_part(y, height),
            Shape::Path { .. } => true,
        }
    }

    #[test]
    fn given_every_letter_that_we_draw_when_drawing_then_something_is_there_and_nothing_leaves_the_cell() {
        // Given
        let (width, height) = (9.0, 19.0);
        let letters = ('\u{2500}'..='\u{1fb3b}').filter(|letter| is_drawn(*letter));
        let is_inside = |shape: &Shape| is_inside(shape, width, height);

        // When
        let wrong: Vec<_> = letters
            .filter(|letter| {
                let shapes = shapes(*letter, width, height, 1.0);
                shapes.is_empty() != (*letter == '\u{2800}') || !shapes.iter().all(is_inside)
            })
            .collect();

        // Then
        assert_eq!(wrong, Vec::<char>::new());
    }
}
