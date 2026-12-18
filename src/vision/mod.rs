//! Pictures of one window for a cloud model that can see, and the frame check that
//! tells whether a pointer action changed what the window shows.
//!
//! Pure logic with no Windows dependency: the frames come from `windows::capture` on
//! Windows. A picture is kept in memory only; nothing here writes one anywhere.

#[cfg(windows)]
pub mod windows;

use std::{
    thread,
    time::{Duration, Instant},
};

/// The longest side of a picture sent to the model, in pixels.
pub const LONG_EDGE: u32 = 1280;
/// How much a zoom may enlarge the part of the window it shows.
const MAX_ZOOM: f64 = 4.0;
/// A pixel counts as changed when one of its colour channels moved by more than this.
const CHANNEL_NOISE: u8 = 24;
/// Fewer changed pixels than this is noise, such as a blinking caret at 100% scale.
const MIN_CHANGED_PIXELS: usize = 64;
/// Neighbouring pixels whose brightness differs by more than this meet at an edge, such
/// as a letter's or an icon's outline; a hover tint's own outline is fainter.
const EDGE: u8 = 64;
/// Neighbouring pixels whose brightness differs by less than this meet at no edge. An
/// edge must cross from one to the other to count as appearing or vanishing, so one a
/// tint only fades does not.
const NO_EDGE: u8 = 32;
/// Fewer edge pixels appearing or vanishing than this is noise; an 8 px icon has twice
/// as many. A blinking caret has as many too, so what flickers is left out instead.
const MIN_CHANGED_EDGES: usize = 16;
/// The thickest and longest a flickering bar may be to pass as a text caret, in pixels:
/// a 1 or 2 pixel caret, scaled up to 150%, a line tall at up to 300%.
const CARET_THICKNESS: usize = 3;
const CARET_LENGTH: usize = 64;

/// One capture of a window's client area: `width` × `height` pixels, 4 bytes each in
/// blue, green, red, unused order, top row first.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Frame {
    /// The part of the frame in `area`, cut to the frame; `None` when nothing is.
    pub fn part(&self, area: Area) -> Option<Self> {
        let area = area.clipped(Area::of(self))?;
        Some(crop(self, (area.x, area.y, area.width, area.height)))
    }
}

impl std::fmt::Debug for Frame {
    /// The size only: a frame's pixels never reach a log or a panic message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Frame({}x{})", self.width, self.height)
    }
}

/// A rectangle of pixels: in a window's client area, or in a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    fn of(frame: &Frame) -> Self {
        Self {
            x: 0,
            y: 0,
            width: frame.width,
            height: frame.height,
        }
    }

    /// The part of `self` inside `within`; `None` when nothing is.
    fn clipped(self, within: Area) -> Option<Self> {
        let right = (self.x.saturating_add(self.width)).min(within.x + within.width);
        let bottom = (self.y.saturating_add(self.height)).min(within.y + within.height);
        let (x, y) = (self.x.max(within.x), self.y.max(within.y));
        (right > x && bottom > y).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
        })
    }
}

/// How a picture maps onto the window: which part of the client area it shows, how big
/// the picture is, and how big the client area was when it was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub shows: Area,
    pub width: u32,
    pub height: u32,
    pub window: (u32, u32),
}

impl View {
    /// The client-area pixel a picture pixel stands for; `None` outside the picture.
    pub fn to_window(&self, x: u32, y: u32) -> Option<(u32, u32)> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let scale = |at: u32, size: u32, start: u32, span: u32| {
            start + ((f64::from(at) + 0.5) * f64::from(span) / f64::from(size)) as u32
        };
        Some((
            scale(x, self.width, self.shows.x, self.shows.width),
            scale(y, self.height, self.shows.y, self.shows.height),
        ))
    }

    /// The client area a rectangle of the picture shows, cut to the picture.
    pub fn area_to_window(&self, area: Area) -> Option<Area> {
        let area = area.clipped(Area {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        })?;
        let edge = |at: u32, size: u32, start: u32, span: u32| {
            start + (u64::from(at) * u64::from(span) / u64::from(size)) as u32
        };
        let (x, right) = (
            edge(area.x, self.width, self.shows.x, self.shows.width),
            edge(
                area.x + area.width,
                self.width,
                self.shows.x,
                self.shows.width,
            ),
        );
        let (y, bottom) = (
            edge(area.y, self.height, self.shows.y, self.shows.height),
            edge(
                area.y + area.height,
                self.height,
                self.shows.y,
                self.shows.height,
            ),
        );
        Some(Area {
            x,
            y,
            width: (right - x).max(1),
            height: (bottom - y).max(1),
        })
    }
}

/// The picture of `frame` to send: the whole client area scaled down so its longer
/// side is at most [`LONG_EDGE`], or with `zoom`, that part of it enlarged up to
/// [`LONG_EDGE`] and at most four times. `None` when the frame or the zoom is empty.
pub fn picture(frame: &Frame, zoom: Option<Area>) -> Option<(View, Frame)> {
    let whole = Area::of(frame);
    let shows = match zoom {
        Some(zoom) => zoom.clipped(whole)?,
        None if whole.width > 0 && whole.height > 0 => whole,
        None => return None,
    };
    let longest = f64::from(shows.width.max(shows.height));
    let limit = if zoom.is_some() { MAX_ZOOM } else { 1.0 };
    let scale = (f64::from(LONG_EDGE) / longest).min(limit);
    let size = |span: u32| ((f64::from(span) * scale).round() as u32).max(1);
    let (width, height) = (size(shows.width), size(shows.height));
    let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
    for row in 0..height {
        let (top, bottom) = span(row, height, shows.y, shows.height);
        for column in 0..width {
            let (left, right) = span(column, width, shows.x, shows.width);
            let mut sum = [0u64; 4];
            for y in top..bottom {
                let start = (y as usize * frame.width as usize + left as usize) * 4;
                let end = start + (right - left) as usize * 4;
                for pixel in frame.bgra[start..end].as_chunks::<4>().0 {
                    for (total, value) in sum.iter_mut().zip(pixel) {
                        *total += u64::from(*value);
                    }
                }
            }
            let count = u64::from((bottom - top) * (right - left));
            bgra.extend(sum.map(|total| ((total + count / 2) / count) as u8));
        }
    }
    let view = View {
        shows,
        width,
        height,
        window: (frame.width, frame.height),
    };
    Some((
        view,
        Frame {
            width,
            height,
            bgra,
        },
    ))
}

/// The source pixels, at least one, that output pixel `at` of `size` averages over a
/// span of `length` pixels from `start`.
fn span(at: u32, size: u32, start: u32, length: u32) -> (u32, u32) {
    let edge = |at: u32| (u64::from(at) * u64::from(length) / u64::from(size)) as u32;
    let first = edge(at);
    let last = edge(at + 1).max(first + 1).min(length);
    (start + first, start + last)
}

/// `frame` as a PNG file, in memory.
pub fn png(frame: &Frame) -> Vec<u8> {
    let mut rows = Vec::with_capacity(frame.height as usize * (frame.width as usize * 3 + 1));
    for row in frame.bgra.chunks_exact(frame.width as usize * 4) {
        rows.push(0);
        for pixel in row.as_chunks::<4>().0 {
            rows.extend([pixel[2], pixel[1], pixel[0]]);
        }
    }
    let mut header = Vec::with_capacity(13);
    header.extend(frame.width.to_be_bytes());
    header.extend(frame.height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut file = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut file, b"IHDR", &header);
    chunk(
        &mut file,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&rows, 6),
    );
    chunk(&mut file, b"IEND", &[]);
    file
}

fn chunk(file: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    file.extend((data.len() as u32).to_be_bytes());
    let start = file.len();
    file.extend(kind);
    file.extend(data);
    let crc = crc32(&file[start..]);
    file.extend(crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Whether `after` shows a change from `before`: a different size, or enough pixels
/// whose colour moved by more than noise.
pub fn changed(before: &Frame, after: &Frame) -> bool {
    if (before.width, before.height) != (after.width, after.height) {
        return true;
    }
    before
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.bgra.as_chunks::<4>().0)
        .filter(|(a, b)| differs(a, b))
        .take(MIN_CHANGED_PIXELS)
        .count()
        >= MIN_CHANGED_PIXELS
}

/// Whether the window looks different in the area of `size` centred on any of `points`:
/// a different window size, or a change there beyond noise.
pub fn changed_near(
    before: &Frame,
    after: &Frame,
    points: &[(u32, u32)],
    size: (u32, u32),
) -> bool {
    if (before.width, before.height) != (after.width, after.height) {
        return true;
    }
    points.iter().any(|&point| {
        let area = area(before, point, size);
        changed(&crop(before, area), &crop(after, area))
    })
}

/// Whether the pixel at `(x, y)` itself changed from `before` to `after` beyond noise,
/// in frames of the same size: what a point's own target shows there, not what paints
/// beside it.
pub fn changed_at(before: &Frame, after: &Frame, (x, y): (u32, u32)) -> bool {
    if (before.width, before.height) != (after.width, after.height)
        || x >= before.width
        || y >= before.height
    {
        return false;
    }
    let at = ((y * before.width + x) * 4) as usize;
    before.bgra[at..at + 3]
        .iter()
        .zip(&after.bgra[at..at + 3])
        .any(|(a, b)| a.abs_diff(*b) > CHANNEL_NOISE)
}

/// Mark in `flickers`, one flag per pixel of `base`, each pixel that `frame` shows
/// changed beyond noise, as a blinking caret or a spinner changes on its own. A frame
/// of another size marks nothing.
pub fn mark_flicker(base: &Frame, frame: &Frame, flickers: &mut [bool]) {
    if (base.width, base.height) != (frame.width, frame.height) {
        return;
    }
    for ((a, b), flickers) in base
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(frame.bgra.as_chunks::<4>().0)
        .zip(flickers)
    {
        *flickers |= differs(a, b);
    }
}

/// Whether the shapes in the area of `size` centred on any of `points` differ: a
/// different window size, or enough edges, where neighbouring pixels differ sharply in
/// brightness, that appear or vanish there, even as few as a small icon has. A hover
/// tint shifts colours but keeps the outlines of what it covers, and its own outline
/// is faint, so it changes no shape; a revealed icon or a moved word does. An edge at
/// or beside a pixel marked in `flickers` (see [`mark_flicker`]) does not count, as
/// long as all that flickers there is caret-sized: anything else that flickers, such as
/// an icon that blinks or appears, a second bar, or a pulse over the area, counts as a
/// change.
pub fn restructured_near(
    before: &Frame,
    after: &Frame,
    flickers: &[bool],
    points: &[(u32, u32)],
    size: (u32, u32),
) -> bool {
    if (before.width, before.height) != (after.width, after.height) {
        return true;
    }
    let (width, height) = (before.width as usize, before.height as usize);
    let flickers_at = |x: usize, y: usize| {
        (y.saturating_sub(1)..(y + 2).min(height)).any(|y| {
            (x.saturating_sub(1)..(x + 2).min(width))
                .any(|x| flickers.get(y * width + x).copied().unwrap_or(false))
        })
    };
    points.iter().any(|&point| {
        let area @ (left, top, area_width, _) = area(before, point, size);
        if !caret_sized(flickers, before.width, area) {
            return true;
        }
        let needed = edges_needed(before, after, area);
        let (before, after) = (crop(before, area), crop(after, area));
        edges(&before)
            .iter()
            .zip(&edges(&after))
            .enumerate()
            .filter(|&(at, (&a, &b))| {
                ((a < NO_EDGE && b > EDGE) || (a > EDGE && b < NO_EDGE))
                    && !flickers_at(
                        left as usize + at % area_width as usize,
                        top as usize + at / area_width as usize,
                    )
            })
            .take(needed)
            .count()
            >= needed
    })
}

/// [`MIN_CHANGED_EDGES`], less a quarter for each of the window's borders that runs
/// through `area` where a pixel changed from `before` to `after`: a shape revealed
/// against the border shows no edge along it, so it has a side fewer inside the window.
fn edges_needed(
    before: &Frame,
    after: &Frame,
    (left, top, width, height): (u32, u32, u32, u32),
) -> usize {
    let changed_at = |x, y| changed_at(before, after, (x, y));
    let (right, bottom) = (left + width, top + height);
    let borders = [
        left == 0 && (top..bottom).any(|y| changed_at(0, y)),
        top == 0 && (left..right).any(|x| changed_at(x, 0)),
        right == before.width && (top..bottom).any(|y| changed_at(right - 1, y)),
        bottom == before.height && (left..right).any(|x| changed_at(x, bottom - 1)),
    ];
    let trimmed = borders.into_iter().filter(|&border| border).count();
    (MIN_CHANGED_EDGES - trimmed * MIN_CHANGED_EDGES / 4).max(MIN_CHANGED_EDGES / 4)
}

/// Whether the pixels marked in `flickers`, one flag per pixel of a frame `width`
/// wide, within `area` are no more than one caret: a single patch of touching pixels,
/// a bar at most [`CARET_THICKNESS`] thick and [`CARET_LENGTH`] long. Two bars, such as
/// a caret and a new minus sign, or a pause icon, are not.
fn caret_sized(
    flickers: &[bool],
    width: u32,
    (left, top, area_width, area_height): (u32, u32, u32, u32),
) -> bool {
    let (left, top, width) = (left as usize, top as usize, width as usize);
    let (area_width, area_height) = (area_width as usize, area_height as usize);
    let marked = |x: usize, y: usize| {
        flickers
            .get((top + y) * width + left + x)
            .copied()
            .unwrap_or(false)
    };
    let mut seen = vec![false; area_width * area_height];
    let mut patches = 0;
    for start in 0..area_width * area_height {
        if seen[start] || !marked(start % area_width, start / area_width) {
            continue;
        }
        patches += 1;
        if patches > 1 {
            return false;
        }
        seen[start] = true;
        let mut patch = vec![start];
        let (mut low_x, mut low_y, mut high_x, mut high_y) = (usize::MAX, usize::MAX, 0, 0);
        while let Some(at) = patch.pop() {
            let (x, y) = (at % area_width, at / area_width);
            (low_x, low_y, high_x, high_y) =
                (low_x.min(x), low_y.min(y), high_x.max(x), high_y.max(y));
            if high_x - low_x >= CARET_LENGTH && high_y - low_y >= CARET_LENGTH {
                return false;
            }
            for y in y.saturating_sub(1)..(y + 2).min(area_height) {
                for x in x.saturating_sub(1)..(x + 2).min(area_width) {
                    let near = y * area_width + x;
                    if !seen[near] && marked(x, y) {
                        seen[near] = true;
                        patch.push(near);
                    }
                }
            }
        }
        let (across, along) = (high_x - low_x + 1, high_y - low_y + 1);
        if across.min(along) > CARET_THICKNESS || across.max(along) > CARET_LENGTH {
            return false;
        }
    }
    true
}

/// The left, top, width and height of the area of `size` centred on `(x, y)`, trimmed
/// where it runs past `frame`'s edges, never shifted inward.
fn area(frame: &Frame, (x, y): (u32, u32), size: (u32, u32)) -> (u32, u32, u32, u32) {
    let around = |at: u32, side: u32, length: u32| {
        let first = at.saturating_sub(side / 2).min(length);
        (
            first,
            (at + side - side / 2).min(length).saturating_sub(first),
        )
    };
    let (left, width) = around(x, size.0, frame.width);
    let (top, height) = around(y, size.1, frame.height);
    (left, top, width, height)
}

fn crop(frame: &Frame, (left, top, width, height): (u32, u32, u32, u32)) -> Frame {
    Frame {
        width,
        height,
        bgra: (top..top + height)
            .flat_map(|row| {
                let start = ((row * frame.width + left) * 4) as usize;
                frame.bgra[start..start + (width * 4) as usize]
                    .iter()
                    .copied()
            })
            .collect(),
    }
}

/// How sharply each pixel's brightness differs from its right and lower neighbours.
fn edges(frame: &Frame) -> Vec<u8> {
    let luma: Vec<u8> = frame
        .bgra
        .as_chunks::<4>()
        .0
        .iter()
        .map(|[b, g, r, _]| {
            ((29 * u16::from(*b) + 150 * u16::from(*g) + 77 * u16::from(*r)) >> 8) as u8
        })
        .collect();
    let (width, height) = (frame.width as usize, frame.height as usize);
    (0..width * height)
        .map(|at| {
            let right = (at % width + 1 < width).then(|| luma[at].abs_diff(luma[at + 1]));
            let below = (at / width + 1 < height).then(|| luma[at].abs_diff(luma[at + width]));
            right.max(below).unwrap_or(0)
        })
        .collect()
}

/// Wait up to `timeout` for the window to change from `before` and settle, capturing it
/// every `poll`: once a capture agrees with the one before it, the two as [`settled`]
/// keeps them, if that still differs from `before`. A change that returns to `before`,
/// shows in only one capture, or never settles in time, is no confirmation. A capture that fails counts as no change; `stop` ends the
/// wait at once.
pub fn wait_for_change(
    before: &Frame,
    timeout: Duration,
    poll: Duration,
    capture: &mut dyn FnMut() -> Option<Frame>,
    stop: &dyn Fn() -> bool,
) -> Option<Frame> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<Frame> = None;
    while Instant::now() < deadline && !stop() {
        thread::sleep(poll);
        let Some(now) = capture() else { continue };
        if let Some(previous) = &last
            && !changed(previous, &now)
        {
            let settled = settled(before, previous, &now);
            if changed(before, &settled) {
                return Some(settled);
            }
        }
        last = Some(now);
    }
    None
}

/// `now`, keeping a pixel's change only where both `previous` and `now` differ from
/// `before` beyond noise and agree with each other; every other pixel is as it was in
/// `before`. Frames of another size than `before` are `now` unchanged.
fn settled(before: &Frame, previous: &Frame, now: &Frame) -> Frame {
    if (before.width, before.height) != (now.width, now.height) {
        return now.clone();
    }
    let mut settled = before.clone();
    for ((pixel, previous), now) in settled
        .bgra
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(previous.bgra.as_chunks::<4>().0)
        .zip(now.bgra.as_chunks::<4>().0)
    {
        if differs(pixel, previous) && differs(pixel, now) && !differs(previous, now) {
            *pixel = *now;
        }
    }
    settled
}

/// Whether two pixels differ beyond noise in any colour channel.
fn differs(a: &[u8; 4], b: &[u8; 4]) -> bool {
    a[..3]
        .iter()
        .zip(&b[..3])
        .any(|(a, b)| a.abs_diff(*b) > CHANNEL_NOISE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, paint: impl Fn(u32, u32) -> [u8; 3]) -> Frame {
        let mut bgra = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let [r, g, b] = paint(x, y);
                bgra.extend([b, g, r, 255]);
            }
        }
        Frame {
            width,
            height,
            bgra,
        }
    }

    #[test]
    fn an_area_at_a_window_edge_is_trimmed_there_not_shifted_inward() {
        let window = frame(40, 30, |_, _| [255; 3]);
        for (point, trimmed) in [
            ((0, 15), (0, 13, 3, 5)),
            ((39, 15), (37, 13, 3, 5)),
            ((20, 0), (18, 0, 5, 3)),
            ((20, 29), (18, 27, 5, 3)),
        ] {
            assert_eq!(area(&window, point, (5, 5)), trimmed, "{point:?}");
        }
    }

    #[test]
    fn a_block_revealed_against_any_window_edge_changes_the_shapes() {
        let blank = frame(400, 300, |_, _| [255; 3]);
        for (left, top) in [
            (0, 0),
            (392, 0),
            (0, 292),
            (392, 292),
            (196, 0),
            (0, 146),
            (392, 146),
            (196, 292),
            (196, 146),
        ] {
            let block = frame(400, 300, |x, y| {
                if (left..left + 8).contains(&x) && (top..top + 8).contains(&y) {
                    [40, 40, 40]
                } else {
                    [255; 3]
                }
            });
            assert!(
                restructured_near(&blank, &block, &[], &[(left + 4, top + 4)], (240, 120)),
                "an 8 px block at {left},{top}"
            );
        }
        let tint = frame(400, 300, |_, _| [192, 224, 255]);
        assert!(
            !restructured_near(&blank, &tint, &[], &[(4, 4)], (240, 120)),
            "a tint over the whole window, its border included"
        );
    }

    #[test]
    fn a_row_against_the_window_border_that_only_changes_colour_keeps_its_shapes() {
        let row = |flush_left: bool, fill: [u8; 3]| {
            let (left, top) = if flush_left { (0, 80) } else { (80, 0) };
            frame(500, 250, move |x, y| {
                let inside = (left..left + 300).contains(&x) && (top..top + 32).contains(&y);
                let outline = x == left + 299
                    || y == top + 31
                    || if flush_left { y == top } else { x == left };
                match (inside, outline) {
                    (false, _) => [255; 3],
                    (true, true) => [0; 3],
                    (true, false) => fill,
                }
            })
        };
        for flush_left in [false, true] {
            let point = if flush_left { (10, 96) } else { (230, 16) };
            for fill in [[0, 120, 215], [213, 232, 255], [176; 3], [175; 3]] {
                assert!(
                    !restructured_near(
                        &row(flush_left, [240; 3]),
                        &row(flush_left, fill),
                        &[],
                        &[point],
                        (240, 120)
                    ),
                    "flush left: {flush_left}, {fill:?}"
                );
            }
        }
    }

    #[test]
    fn a_block_revealed_in_a_window_corner_changes_the_shapes_wherever_the_area_reaches_it() {
        let blank = frame(400, 300, |_, _| [255; 3]);
        for side in [6, 8] {
            let block = frame(400, 300, |x, y| {
                if x < side && y < side {
                    [40, 40, 40]
                } else {
                    [255; 3]
                }
            });
            for point in [(4, 4), (100, 60), (106, 60), (110, 60)] {
                assert!(
                    restructured_near(&blank, &block, &[], &[point], (240, 120)),
                    "{side} px block, point {point:?}"
                );
            }
        }
    }

    fn rgb(frame: &Frame, x: u32, y: u32) -> [u8; 3] {
        let at = ((y * frame.width + x) * 4) as usize;
        [frame.bgra[at + 2], frame.bgra[at + 1], frame.bgra[at]]
    }

    #[test]
    fn a_big_window_is_sent_with_its_long_edge_at_1280_and_points_map_back() {
        let red_right_half = frame(
            2560,
            1440,
            |x, _| if x >= 1280 { [255, 0, 0] } else { [255; 3] },
        );
        let (view, picture) = picture(&red_right_half, None).unwrap();
        assert_eq!((picture.width, picture.height), (1280, 720));
        assert_eq!(view.window, (2560, 1440));
        assert_eq!(rgb(&picture, 700, 300), [255, 0, 0]);
        assert_eq!(rgb(&picture, 500, 300), [255, 255, 255]);
        assert_eq!(view.to_window(640, 360), Some((1281, 721)));
        assert_eq!(view.to_window(1279, 719), Some((2559, 1439)));
        assert_eq!(view.to_window(1280, 0), None, "outside the picture");
    }

    #[test]
    fn a_small_window_is_never_enlarged() {
        let (view, picture) = picture(&frame(800, 600, |_, _| [9; 3]), None).unwrap();
        assert_eq!((picture.width, picture.height), (800, 600));
        assert_eq!(view.to_window(10, 20), Some((10, 20)));
    }

    #[test]
    fn a_zoom_enlarges_its_part_at_most_four_times_and_maps_back_into_it() {
        let dot = frame(1000, 800, |x, y| {
            if (500..510).contains(&x) && (400..410).contains(&y) {
                [0, 0, 255]
            } else {
                [255; 3]
            }
        });
        let zoom = Area {
            x: 480,
            y: 380,
            width: 50,
            height: 40,
        };
        let (view, zoomed) = picture(&dot, Some(zoom)).unwrap();
        assert_eq!((zoomed.width, zoomed.height), (200, 160));
        assert_eq!(view.shows, zoom);
        assert_eq!(
            rgb(&zoomed, 100, 100),
            [0, 0, 255],
            "the dot, four times bigger"
        );
        assert_eq!(view.to_window(100, 100), Some((505, 405)));
        let (_, wide) = picture(
            &dot,
            Some(Area {
                x: 0,
                y: 0,
                width: 640,
                height: 100,
            }),
        )
        .unwrap();
        assert_eq!(
            (wide.width, wide.height),
            (1280, 200),
            "capped at the long edge"
        );
        assert!(
            picture(
                &dot,
                Some(Area {
                    x: 2000,
                    y: 0,
                    width: 5,
                    height: 5
                })
            )
            .is_none()
        );
    }

    #[test]
    fn a_box_in_a_picture_maps_to_the_window_area_it_shows() {
        let (view, _) = picture(&frame(2560, 1440, |_, _| [0; 3]), None).unwrap();
        let area = view
            .area_to_window(Area {
                x: 100,
                y: 50,
                width: 200,
                height: 100,
            })
            .unwrap();
        assert_eq!(
            area,
            Area {
                x: 200,
                y: 100,
                width: 400,
                height: 200
            }
        );
        let cut = view
            .area_to_window(Area {
                x: 1200,
                y: 700,
                width: 500,
                height: 500,
            })
            .unwrap();
        assert_eq!((cut.x + cut.width, cut.y + cut.height), (2560, 1440));
    }

    #[test]
    fn the_png_decodes_to_the_same_pixels() {
        let original = frame(3, 2, |x, y| [x as u8 * 80, y as u8 * 120, 7]);
        let file = png(&original);
        let decoder = ::png::Decoder::new(std::io::Cursor::new(file));
        let mut reader = decoder.read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(
            &pixels[..info.buffer_size()],
            &[
                0, 0, 7, 80, 0, 7, 160, 0, 7, 0, 120, 7, 80, 120, 7, 160, 120, 7
            ]
        );
    }

    #[test]
    fn a_blinking_caret_is_noise_and_a_moved_box_is_a_change() {
        let blank = frame(400, 300, |_, _| [255; 3]);
        let caret = frame(400, 300, |x, y| {
            if (100..102).contains(&x) && (50..70).contains(&y) {
                [0; 3]
            } else {
                [255; 3]
            }
        });
        let shade = frame(400, 300, |_, _| [240; 3]);
        let boxed = frame(400, 300, |x, y| {
            if (200..220).contains(&x) && (100..120).contains(&y) {
                [0, 0, 255]
            } else {
                [255; 3]
            }
        });
        assert!(!changed(&blank, &caret));
        assert!(!changed(&blank, &shade), "a colour shift within noise");
        assert!(changed(&blank, &boxed));
        assert!(
            changed(&blank, &frame(401, 300, |_, _| [255; 3])),
            "resized"
        );
    }

    #[test]
    fn only_a_change_near_the_points_counts_as_near() {
        let before = frame(400, 300, |_, _| [255; 3]);
        let far = frame(
            400,
            300,
            |x, y| if x > 300 && y > 200 { [0; 3] } else { [255; 3] },
        );
        let near = frame(
            400,
            300,
            |x, y| if x < 40 && y < 40 { [0; 3] } else { [255; 3] },
        );
        let at = [(20, 20)];
        assert!(!changed_near(&before, &far, &at, (120, 60)));
        assert!(changed_near(&before, &near, &at, (120, 60)));
        assert!(changed_near(
            &before,
            &frame(401, 300, |_, _| [255; 3]),
            &at,
            (120, 60)
        ));
    }

    #[test]
    fn only_a_change_both_settled_captures_show_counts() {
        let before = frame(200, 100, |_, _| [80; 3]);
        let poll = Duration::from_millis(1);
        let settle = |first: Frame, second: Frame| {
            let mut frames = [first, second, before.clone()].into_iter();
            wait_for_change(
                &before,
                Duration::from_millis(40),
                poll,
                &mut || frames.next(),
                &|| false,
            )
        };
        let held = (90, 25);
        for (first, second, counts) in [
            (80, 105, false),
            (81, 105, false),
            (160, 210, false),
            (210, 210, true),
        ] {
            let sample = |value| {
                frame(200, 100, move |x, y| {
                    if (x, y) == held {
                        [value; 3]
                    } else if y == 0 && x < 100 {
                        [190; 3]
                    } else {
                        [80; 3]
                    }
                })
            };
            let settled = settle(sample(first), sample(second)).unwrap();
            assert_eq!(
                changed_at(&before, &settled, held),
                counts,
                "{first}, {second}"
            );
        }
        for transient in [1, 16, 32, 63] {
            let changed_first = |count| {
                frame(200, 100, move |x, y| {
                    if y == 0 && x < count {
                        [220; 3]
                    } else {
                        [80; 3]
                    }
                })
            };
            assert!(
                settle(changed_first(transient), changed_first(64)).is_none(),
                "{transient} pixels, then 64, then none"
            );
        }
    }

    #[test]
    fn a_change_is_reported_once_it_settles_and_no_change_is_reported_as_none() {
        let before = frame(100, 100, |_, _| [255; 3]);
        let after = frame(100, 100, |x, _| if x < 50 { [0; 3] } else { [255; 3] });
        let never = || false;
        let poll = Duration::from_millis(1);

        let flashed = frame(100, 100, |_, y| if y < 50 { [0; 3] } else { [255; 3] });
        let mut frames = vec![before.clone(), after.clone(), after.clone(), flashed].into_iter();
        let mut captures = 0;
        assert_eq!(
            wait_for_change(
                &before,
                Duration::from_secs(5),
                poll,
                &mut || {
                    captures += 1;
                    frames.next()
                },
                &never
            ),
            Some(after.clone()),
            "the capture that agreed, never a later one"
        );
        assert_eq!(captures, 3, "waited until two captures agreed");

        let mut blip = after.clone();
        blip.bgra[(10 * 100 + 75) * 4] = 255 - 25;
        let mut frames = vec![after.clone(), blip].into_iter();
        let settled = wait_for_change(
            &before,
            Duration::from_secs(5),
            poll,
            &mut || frames.next(),
            &never,
        )
        .unwrap();
        assert_eq!(settled, after, "a pixel only one capture changed");
        assert!(!changed_at(&before, &settled, (75, 10)));

        let mut same = || Some(before.clone());
        assert!(
            wait_for_change(&before, Duration::from_millis(30), poll, &mut same, &never).is_none()
        );

        let mut failing = || None;
        assert!(
            wait_for_change(
                &before,
                Duration::from_millis(30),
                poll,
                &mut failing,
                &never
            )
            .is_none()
        );

        let mut flash = vec![after.clone(), before.clone(), before.clone()].into_iter();
        assert!(
            wait_for_change(
                &before,
                Duration::from_millis(30),
                poll,
                &mut || flash.next(),
                &never
            )
            .is_none(),
            "a change that went back is no change"
        );

        let mut changing = || Some(after.clone());
        assert!(
            wait_for_change(
                &before,
                Duration::from_secs(5),
                poll,
                &mut changing,
                &|| true
            )
            .is_none(),
            "stopped"
        );
    }
}
