//! Where the boxes of a class diagram stand, and how the lines run between them.
//!
//! Boxes stand in rows, supertypes above what extends them and classes above what they hold. Lines that skip a row get a
//! narrow place in it, so that they do not run through boxes. Lines that come from one box share it.

use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// Between two boxes, by their numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub from: usize,
    pub to: usize,
    /// Is `to` the supertype, which belongs above?
    pub is_upward: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gaps {
    pub boxes: f32,
    pub rows: f32,
    /// Rows that are wider than this are divided.
    pub widest: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Picture {
    /// Upper left corners.
    pub boxes: Vec<Point>,
    /// From the edge of one box to the edge of the other, for each link. Empty for what links to itself.
    pub lines: Vec<Vec<Point>>,
    pub size: Size,
}

/// A line that crosses more rows goes straight.
const LONGEST: usize = 40;
/// Width that a line takes in a row it only passes.
const LINE: f32 = 12.0;
const SWEEPS: usize = 12;

pub fn arrange(sizes: &[Size], links: &[Link], gaps: Gaps) -> Picture {
    let links: Vec<Link> = links.iter().copied().filter(|it| it.from.max(it.to) < sizes.len()).collect();
    let mut picture = Picture {
        boxes: vec![Point::default(); sizes.len()],
        lines: vec![Vec::new(); links.len()],
        size: Size::default(),
    };
    let mut parts: Vec<_> =
        parts(sizes.len(), &links).iter().map(|part| Part::arrange(part, sizes, &links, gaps)).collect();
    // What hangs together most comes first, and boxes without any line last.
    parts.sort_by_key(|part| std::cmp::Reverse(part.members.len()));

    let area: f32 = parts.iter().map(|part| (part.size.width + gaps.boxes) * (part.size.height + gaps.rows)).sum();
    let broadest = parts.iter().map(|part| part.size.width).fold(0.0, f32::max);
    let width = broadest.max((area * 1.6).sqrt().min(gaps.widest));
    let (mut at, mut lowest) = (Point::default(), 0.0_f32);
    for part in parts {
        if at.x > 0.0 && at.x + part.size.width > width {
            at = Point { x: 0.0, y: lowest + gaps.rows };
        }
        for (member, place) in part.members.iter().zip(&part.boxes) {
            picture.boxes[*member] = Point { x: at.x + place.x, y: at.y + place.y };
        }
        for (link, line) in part.lines {
            picture.lines[link] = line.into_iter().map(|it| Point { x: at.x + it.x, y: at.y + it.y }).collect();
        }
        lowest = lowest.max(at.y + part.size.height);
        picture.size.width = picture.size.width.max(at.x + part.size.width);
        at.x += part.size.width + gaps.boxes;
    }
    picture.size.height = lowest;
    picture
}

/// Boxes that are linked, directly or through others.
fn parts(count: usize, links: &[Link]) -> Vec<Vec<usize>> {
    let mut next = vec![Vec::new(); count];
    for link in links {
        next[link.from].push(link.to);
        next[link.to].push(link.from);
    }
    let mut is_seen = vec![false; count];
    let mut parts = Vec::new();
    for start in 0..count {
        if std::mem::replace(&mut is_seen[start], true) {
            continue;
        }
        let (mut part, mut open) = (vec![start], vec![start]);
        while let Some(node) = open.pop() {
            for other in &next[node] {
                if !std::mem::replace(&mut is_seen[*other], true) {
                    part.push(*other);
                    open.push(*other);
                }
            }
        }
        part.sort_unstable();
        parts.push(part);
    }
    parts
}

struct Part {
    members: Vec<usize>,
    boxes: Vec<Point>,
    lines: Vec<(usize, Vec<Point>)>,
    size: Size,
}

/// A box, or the place of a line in a row that it passes.
struct Spot {
    width: f32,
    row: usize,
    above: Vec<usize>,
    below: Vec<usize>,
}

/// Upper and lower end.
type Edge = (usize, usize);

impl Part {
    fn arrange(members: &[usize], sizes: &[Size], links: &[Link], gaps: Gaps) -> Self {
        let own = |node: usize| members.binary_search(&node).ok();
        let inside: Vec<_> = links
            .iter()
            .enumerate()
            .filter(|(_, link)| link.from != link.to)
            .filter_map(|(at, link)| Some((at, own(link.from)?, own(link.to)?, link.is_upward)))
            .collect();
        let edges = without_circles(members.len(), &inside);
        let widths: Vec<f32> = members.iter().map(|member| sizes[*member].width).collect();
        let rows = divided(&rows(members.len(), &edges), &widths, gaps);

        let mut spots: Vec<Spot> = rows
            .iter()
            .zip(&widths)
            .map(|(row, width)| Spot { width: *width, row: *row, above: Vec::new(), below: Vec::new() })
            .collect();
        let mut trunks = Trunks::new();
        let chains: Vec<Vec<usize>> = edges
            .iter()
            .zip(&inside)
            .map(|(edge, (_, from, ..))| chain(&mut spots, &mut trunks, *edge, *from == edge.0))
            .collect();

        let mut order = vec![Vec::new(); rows.iter().max().map_or(0, |last| last + 1)];
        for (at, spot) in spots.iter().enumerate() {
            order[spot.row].push(at);
        }
        // Lines that pass a row begin in its middle. At its end each row would stand further to the side than the last.
        for row in &mut order {
            let boxes = row.partition_point(|spot| *spot < members.len());
            row[boxes / 2..].rotate_left(boxes - boxes / 2);
        }
        untangle(&mut order, &spots);
        let centers = centers(&order, &spots, gaps.boxes);

        let height = |spot: usize| members.get(spot).map_or(0.0, |member| sizes[*member].height);
        let mut tops = Vec::with_capacity(order.len());
        let mut bottom = 0.0;
        for row in &order {
            tops.push(bottom);
            bottom += row.iter().map(|spot| height(*spot)).fold(0.0, f32::max) + gaps.rows;
        }
        let left = |spot: usize| centers[spot] - spots[spot].width / 2.0;
        let boxes = (0..members.len()).map(|at| Point { x: left(at), y: tops[rows[at]] }).collect();

        let ends = Ends::new(&chains, &centers, &widths);
        let line = |at: usize| {
            let chain = &chains[at];
            let (top, last) = (chain[0], chain[chain.len() - 1]);
            let mut line = vec![Point { x: ends.upper[at], y: tops[rows[top]] + height(top) }];
            for spot in &chain[1..chain.len() - 1] {
                let row = spots[*spot].row;
                let end = order[row].iter().map(|other| height(*other)).fold(0.0, f32::max);
                line.push(Point { x: centers[*spot], y: tops[row] });
                line.push(Point { x: centers[*spot], y: tops[row] + end });
            }
            line.push(Point { x: ends.lower[at], y: tops[rows[last]] });
            let (link, from, ..) = inside[at];
            if from != top {
                line.reverse();
            }
            (link, line)
        };
        let right = (0..spots.len()).map(|spot| left(spot) + spots[spot].width).fold(0.0, f32::max);
        Self {
            members: members.to_vec(),
            boxes,
            lines: (0..chains.len()).map(line).collect(),
            size: Size { width: right, height: (bottom - gaps.rows).max(0.0) },
        }
    }
}

/// Turns a line around where it would close a circle. Supertypes come first, so they stay above.
fn without_circles(count: usize, links: &[(usize, usize, usize, bool)]) -> Vec<Edge> {
    let mut below = vec![Vec::new(); count];
    let mut edges = vec![(0, 0); links.len()];
    let mut seen = vec![usize::MAX; count];
    for is_first in [true, false] {
        for (at, (_, from, to, is_upward)) in links.iter().enumerate().filter(|(_, link)| link.3 == is_first) {
            let (top, bottom) = if *is_upward { (*to, *from) } else { (*from, *to) };
            let edge = if reaches(&below, bottom, top, &mut seen, at) { (bottom, top) } else { (top, bottom) };
            below[edge.0].push(edge.1);
            edges[at] = edge;
        }
    }
    edges
}

fn reaches(below: &[Vec<usize>], from: usize, to: usize, seen: &mut [usize], mark: usize) -> bool {
    let mut open = vec![from];
    while let Some(node) = open.pop() {
        if node == to {
            return true;
        }
        if std::mem::replace(&mut seen[node], mark) != mark {
            open.extend(&below[node]);
        }
    }
    false
}

/// A row for each, below everything above it, and as near to that as it goes.
fn rows(count: usize, edges: &[Edge]) -> Vec<usize> {
    let (mut below, mut waits) = (vec![Vec::new(); count], vec![0; count]);
    for (top, bottom) in edges {
        below[*top].push(*bottom);
        waits[*bottom] += 1;
    }
    let is_top: Vec<bool> = waits.iter().map(|above| *above == 0).collect();
    let mut order: Vec<usize> = (0..count).filter(|node| is_top[*node]).collect();
    let mut rows = vec![0; count];
    let mut next = 0;
    while let Some(node) = order.get(next).copied() {
        next += 1;
        for bottom in &below[node] {
            rows[*bottom] = rows[*bottom].max(rows[node] + 1);
            waits[*bottom] -= 1;
            if waits[*bottom] == 0 {
                order.push(*bottom);
            }
        }
    }
    // A supertype with nothing above it stands next to what extends it, not at the top of everything.
    for node in (0..count).filter(|node| is_top[*node]) {
        if let Some(nearest) = below[node].iter().map(|bottom| rows[*bottom]).min() {
            rows[node] = nearest - 1;
        }
    }
    rows
}

/// Puts what does not fit into a row of its own. No line runs inside of a row, so any division is right.
fn divided(rows: &[usize], widths: &[f32], gaps: Gaps) -> Vec<usize> {
    let mut divided = vec![0; rows.len()];
    let mut next = 0;
    for row in 0..rows.iter().max().map_or(0, |last| last + 1) {
        let mut taken = 0.0;
        let mut is_empty = true;
        for node in (0..rows.len()).filter(|node| rows[*node] == row) {
            if !is_empty && taken + widths[node] > gaps.widest {
                next += 1;
                taken = 0.0;
            }
            is_empty = false;
            divided[node] = next;
            taken += widths[node] + gaps.boxes;
        }
        next += usize::from(!is_empty);
    }
    divided
}

/// The spot of the lines from one box in each row they pass, for those that point down and those that point up.
type Trunks = HashMap<(usize, bool, usize), usize>;

/// The spots a line passes, with new ones in the rows between.
fn chain(spots: &mut Vec<Spot>, trunks: &mut Trunks, (top, bottom): Edge, is_down: bool) -> Vec<usize> {
    let between: Range<usize> = spots[top].row + 1..spots[bottom].row;
    let mut chain = vec![top];
    if between.len() <= LONGEST {
        for row in between {
            chain.push(*trunks.entry((top, is_down, row)).or_insert_with(|| {
                spots.push(Spot { width: LINE, row, above: Vec::new(), below: Vec::new() });
                spots.len() - 1
            }));
        }
    }
    chain.push(bottom);
    for pair in chain.windows(2) {
        let is_new = !spots[pair[0]].below.contains(&pair[1]);
        if is_new && spots[pair[1]].row == spots[pair[0]].row + 1 {
            spots[pair[0]].below.push(pair[1]);
            spots[pair[1]].above.push(pair[0]);
        }
    }
    chain
}

fn places(order: &[Vec<usize>], count: usize) -> Vec<usize> {
    let mut places = vec![0; count];
    for row in order {
        for (place, spot) in row.iter().enumerate() {
            places[*spot] = place;
        }
    }
    places
}

/// Orders each row by where its neighbours stand, up and down again, and keeps the order in which the fewest lines cross.
fn untangle(order: &mut Vec<Vec<usize>>, spots: &[Spot]) {
    let mut places = places(order, spots.len());
    let mut best = (crossings(order, spots, &places), order.clone());
    for sweep in 0..SWEEPS {
        if best.0 == 0 {
            break;
        }
        let is_down = sweep % 2 == 0;
        let count = order.len();
        for step in 0..count {
            let row = &mut order[if is_down { step } else { count - 1 - step }];
            let mean = |spot: &usize| {
                let next = if is_down { &spots[*spot].above } else { &spots[*spot].below };
                let sum: usize = next.iter().map(|other| places[*other]).sum();
                if next.is_empty() { precise(places[*spot]) } else { precise(sum) / precise(next.len()) }
            };
            let mut keyed: Vec<_> = row.iter().map(|spot| (mean(spot), *spot)).collect();
            keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (place, (_, spot)) in keyed.into_iter().enumerate() {
                row[place] = spot;
                places[spot] = place;
            }
        }
        let now = crossings(order, spots, &places);
        if now < best.0 {
            best = (now, order.clone());
        }
    }
    *order = best.1;
}

#[expect(clippy::cast_precision_loss, reason = "counts of boxes are small")]
fn precise(count: usize) -> f32 {
    count as f32
}

fn crossings(order: &[Vec<usize>], spots: &[Spot], places: &[usize]) -> usize {
    let mut all = 0;
    for (row, next) in order.iter().zip(order.iter().skip(1)) {
        // How many lines so far end at each place or after it, as a tree of sums.
        let mut sums = vec![0_usize; next.len() + 1];
        let mut so_far = 0;
        for spot in row {
            let mut ends: Vec<usize> = spots[*spot].below.iter().map(|other| places[*other]).collect();
            ends.sort_unstable();
            for end in &ends {
                let (mut at, mut not_after) = (end + 1, 0);
                while at > 0 {
                    not_after += sums[at];
                    at &= at - 1;
                }
                all += so_far - not_after;
            }
            for end in &ends {
                let mut at = end + 1;
                while at < sums.len() {
                    sums[at] += 1;
                    at += at.isolate_lowest_one();
                }
            }
            so_far += ends.len();
        }
    }
    all
}

/// Moves each spot towards the middle of its neighbours, as far as the others in its row let it.
fn centers(order: &[Vec<usize>], spots: &[Spot], gap: f32) -> Vec<f32> {
    let mut centers = vec![0.0; spots.len()];
    for row in order {
        let mut at = 0.0;
        for spot in row {
            centers[*spot] = at + spots[*spot].width / 2.0;
            at += spots[*spot].width + gap;
        }
    }
    for sweep in 0..SWEEPS {
        let is_down = sweep % 2 == 0;
        for step in 0..order.len() {
            let row = &order[if is_down { step } else { order.len() - 1 - step }];
            let wish = |spot: &usize| {
                let own = &spots[*spot];
                let next = if is_down { &own.above } else { &own.below };
                let sum: f32 = next.iter().map(|other| centers[*other]).sum();
                if next.is_empty() { centers[*spot] } else { sum / precise(next.len()) }
            };
            let wishes: Vec<f32> = row.iter().map(wish).collect();
            for (spot, center) in row.iter().zip(spread(row, &wishes, spots, gap)) {
                centers[*spot] = center;
            }
        }
    }
    let left = (0..spots.len()).map(|spot| centers[spot] - spots[spot].width / 2.0).fold(f32::INFINITY, f32::min);
    centers.iter().map(|center| center - left).collect()
}

/// The places nearest to the wishes that keep the order and the distances. Neighbours whose wishes collide move together,
/// to the mean of what they want.
fn spread(row: &[usize], wishes: &[f32], spots: &[Spot], gap: f32) -> Vec<f32> {
    let mut offsets = Vec::with_capacity(row.len());
    let mut offset = 0.0;
    for (at, spot) in row.iter().enumerate() {
        if at > 0 {
            offset += (spots[row[at - 1]].width + spots[*spot].width) / 2.0 + gap;
        }
        offsets.push(offset);
    }
    // The sum of the wishes of a group, and how many there are in it.
    let mut groups: Vec<(f32, usize)> = Vec::new();
    for (wish, offset) in wishes.iter().zip(&offsets) {
        let mut group = (wish - offset, 1);
        while let Some(before) = groups.pop_if(|before| before.0 / precise(before.1) > group.0 / precise(group.1)) {
            group = (group.0 + before.0, group.1 + before.1);
        }
        groups.push(group);
    }
    let starts = groups.into_iter().flat_map(|(sum, count)| std::iter::repeat_n(sum / precise(count), count));
    starts.zip(offsets).map(|(start, offset)| start + offset).collect()
}

/// Where lines leave and enter their boxes, side by side in the order of where they go.
struct Ends {
    upper: Vec<f32>,
    lower: Vec<f32>,
}

impl Ends {
    fn new(chains: &[Vec<usize>], centers: &[f32], widths: &[f32]) -> Self {
        let spread = |own: fn(&[usize]) -> (usize, usize)| {
            let mut lines: Vec<_> = chains.iter().map(|chain| own(chain)).enumerate().collect();
            lines.sort_by(|(_, a), (_, b)| {
                a.0.cmp(&b.0).then(centers[a.1].total_cmp(&centers[b.1])).then(a.1.cmp(&b.1))
            });
            let mut ends = vec![0.0; chains.len()];
            for same in lines.chunk_by(|(_, a), (_, b)| a.0 == b.0) {
                let node = same[0].1.0;
                let trunks: Vec<_> = same.chunk_by(|(_, a), (_, b)| a.1 == b.1).collect();
                let step = widths[node] / precise(trunks.len() + 1);
                for (at, trunk) in trunks.into_iter().enumerate() {
                    for (line, _) in trunk {
                        ends[*line] = centers[node] - widths[node] / 2.0 + step * precise(at + 1);
                    }
                }
            }
            ends
        };
        Self {
            upper: spread(|chain| (chain[0], chain[1])),
            lower: spread(|chain| (chain[chain.len() - 1], chain[chain.len() - 2])),
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const GAPS: Gaps = Gaps { boxes: 20.0, rows: 40.0, widest: 1000.0 };

    fn holds(from: usize, to: usize) -> Link {
        Link { from, to, is_upward: false }
    }

    fn extends(from: usize, to: usize) -> Link {
        Link { from, to, is_upward: true }
    }

    fn sizes(count: usize) -> Vec<Size> {
        let size = |at: usize| Size { width: 80.0 + precise(at * 37 % 90), height: 30.0 + precise(at * 53 % 120) };
        (0..count).map(size).collect()
    }

    /// The same numbers at each run.
    fn links(boxes: usize, count: usize, seed: usize) -> Vec<Link> {
        let next = |at: &usize| Some((at * 1_103 + 12_345) % 1_000_003);
        let numbers: Vec<_> = std::iter::successors(Some(seed + 7), next).take(count * 3).collect();
        let link = |of: &[usize]| Link { from: of[0] % boxes, to: of[1] % boxes, is_upward: of[2].is_multiple_of(3) };
        numbers.chunks(3).map(link).collect()
    }

    fn overlaps(sizes: &[Size], picture: &Picture) -> Vec<(usize, usize)> {
        let is_over = |a: usize, b: usize| {
            let (one, other) = (picture.boxes[a], picture.boxes[b]);
            one.x + sizes[a].width > other.x + 0.1
                && other.x + sizes[b].width > one.x + 0.1
                && one.y + sizes[a].height > other.y + 0.1
                && other.y + sizes[b].height > one.y + 0.1
        };
        let pairs = (0..sizes.len()).flat_map(|a| (a + 1..sizes.len()).map(move |b| (a, b)));
        pairs.filter(|(a, b)| is_over(*a, *b)).collect()
    }

    fn is_at_edge(point: Point, corner: Point, size: Size) -> bool {
        let is_level = (point.y - corner.y).abs() < 0.1 || (point.y - corner.y - size.height).abs() < 0.1;
        is_level && point.x >= corner.x && point.x <= corner.x + size.width
    }

    fn ends_well(link: &Link, line: &[Point], picture: &Picture, sizes: &[Size]) -> bool {
        let is_at = |point: Point, at: usize| is_at_edge(point, picture.boxes[at], sizes[at]);
        match (line.first(), line.last()) {
            (Some(first), Some(last)) => is_at(*first, link.from) && is_at(*last, link.to),
            _ => link.from == link.to,
        }
    }

    #[rstest]
    #[case::nothing(0, 0)]
    #[case::one(1, 0)]
    #[case::not_linked(30, 0)]
    #[case::few_lines(40, 25)]
    #[case::many_lines(40, 200)]
    #[case::circles(5, 60)]
    fn given_any_links_when_arranging_then_no_box_covers_another_and_lines_end_at_their_boxes(
        #[case] boxes: usize,
        #[case] count: usize,
        #[values(1, 2, 3)] seed: usize,
    ) {
        // Given
        let (sizes, links) = (sizes(boxes), links(boxes.max(1), count, seed));

        // When
        let picture = arrange(&sizes, &links, GAPS);

        // Then
        assert_eq!(overlaps(&sizes, &picture), []);
        let is_inside = |(corner, size): (&Point, &Size)| {
            corner.x >= -0.1
                && corner.y >= -0.1
                && corner.x + size.width <= picture.size.width + 0.1
                && corner.y + size.height <= picture.size.height + 0.1
        };
        assert!(picture.boxes.iter().zip(&sizes).all(is_inside));
        assert!(links.iter().zip(&picture.lines).all(|(link, line)| ends_well(link, line, &picture, &sizes)));
    }

    #[test]
    fn given_supertypes_and_held_classes_when_arranging_then_the_first_stand_above_and_the_others_below() {
        // Given
        let links = [extends(1, 0), extends(2, 0), holds(1, 3), holds(3, 2)];

        // When
        let picture = arrange(&sizes(4), &links, GAPS);

        // Then
        let tops: Vec<f32> = picture.boxes.iter().map(|corner| corner.y).collect();
        assert!(tops[0] < tops[1] && tops[1] < tops[3] && tops[3] < tops[2], "{tops:?}");
    }

    /// The supertype holds the class that extends it.
    #[test]
    fn given_circle_when_arranging_then_the_supertype_stays_above() {
        // Given
        let links = [holds(1, 0), extends(1, 0), holds(0, 1)];

        // When
        let picture = arrange(&sizes(2), &links, GAPS);

        // Then
        assert!(picture.boxes[0].y < picture.boxes[1].y);
    }

    #[test]
    fn given_interface_with_many_implementations_when_arranging_then_they_take_several_rows() {
        // Given
        let links: Vec<_> = (1..60).map(|at| extends(at, 0)).collect();

        // When
        let picture = arrange(&sizes(60), &links, GAPS);

        // Then
        assert!(picture.size.width <= GAPS.widest * 1.5, "{:?}", picture.size);
        assert_eq!(overlaps(&sizes(60), &picture), []);
    }

    #[test]
    fn given_two_pairs_that_cross_when_arranging_then_they_do_not() {
        // Given
        let links = [holds(0, 3), holds(1, 2), holds(4, 0), holds(4, 1)];

        // When
        let picture = arrange(&[Size { width: 100.0, height: 50.0 }; 5], &links, GAPS);

        // Then
        let x = |at: usize| picture.boxes[at].x;
        assert_eq!(x(0) < x(1), x(3) < x(2));
    }

    #[test]
    fn given_line_that_skips_a_row_when_arranging_then_it_runs_beside_the_boxes_in_it() {
        // Given
        let same = [Size { width: 100.0, height: 50.0 }; 3];
        let links = [holds(0, 1), holds(1, 2), holds(0, 2)];

        // When
        let picture = arrange(&same, &links, GAPS);

        // Then
        let middle = picture.boxes[1];
        let passes = |point: &&Point| point.y >= middle.y && point.y <= middle.y + 50.0;
        let passing: Vec<_> = picture.lines[2].iter().filter(passes).collect();
        assert_eq!(passing.len(), 2);
        assert!(passing.iter().all(|point| point.x < middle.x || point.x > middle.x + 100.0), "{passing:?}");
    }
}
