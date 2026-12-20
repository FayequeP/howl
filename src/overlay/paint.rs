use std::time::Duration;

use super::{
    annotation::{Annotations, Badge, Stage},
    contract::TargetRect,
    label::{INK, Metrics, SIGNAL_ORANGE, SLATE, SURFACE},
    layout::{Companion, Marker},
};

/// The overlay window's pixels as top-down premultiplied 0xAARRGGBB, the format
/// a 32-bit layered window takes.
pub(super) struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let len = usize::try_from(width.max(0)).unwrap_or(0)
            * usize::try_from(height.max(0)).unwrap_or(0);
        Self {
            width,
            height,
            pixels: vec![0; len],
        }
    }

    #[cfg(test)]
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        self.index(x, y).map_or(0, |index| self.pixels[index])
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        ((0..self.width).contains(&x) && (0..self.height).contains(&y))
            .then(|| (y * self.width + x) as usize)
    }

    /// Draws `color` (0xRRGGBB) over pixel (x, y) at `coverage` from 0 to 1.
    fn blend(&mut self, x: i32, y: i32, color: u32, coverage: f32) {
        let alpha = (coverage.clamp(0.0, 1.0) * 255.0).round() as u32;
        if alpha == 0 {
            return;
        }
        let source = (alpha << 24)
            | [16, 8, 0]
                .iter()
                .map(|shift| (((color >> shift) & 0xff) * alpha / 255) << shift)
                .sum::<u32>();
        self.over(x, y, source);
    }

    /// Composites a premultiplied pixel over pixel (x, y).
    fn over(&mut self, x: i32, y: i32, source: u32) {
        let Some(index) = self.index(x, y) else {
            return;
        };
        let keep = 255 - (source >> 24);
        let below = self.pixels[index];
        self.pixels[index] = [24, 16, 8, 0]
            .iter()
            .map(|shift| {
                let channel = ((source >> shift) & 0xff) + ((below >> shift) & 0xff) * keep / 255;
                channel.min(255) << shift
            })
            .sum();
    }

    /// Draws `color` over each pixel at its `coverage` from 0 to 255, such as
    /// a text mask the size of the canvas.
    pub fn tint(&mut self, coverage: &[u8], color: u32) {
        for (index, &amount) in coverage.iter().enumerate().take(self.pixels.len()) {
            if amount > 0 {
                let (x, y) = (index as i32 % self.width, index as i32 / self.width);
                self.blend(x, y, color, f32::from(amount) / 255.0);
            }
        }
    }

    /// Composites premultiplied square art over `at`.
    fn image(&mut self, at: TargetRect, pixels: &[u32]) {
        for (row, line) in pixels.chunks(at.width().max(1) as usize).enumerate() {
            for (column, &pixel) in line.iter().enumerate() {
                if pixel >> 24 != 0 {
                    self.over(at.left + column as i32, at.top + row as i32, pixel);
                }
            }
        }
    }

    /// Paints `color` over `bounds` at the coverage `shape` gives each pixel centre.
    fn shape(&mut self, bounds: TargetRect, color: u32, shape: impl Fn(f32, f32) -> f32) {
        for y in bounds.top.max(0)..bounds.bottom.min(self.height) {
            for x in bounds.left.max(0)..bounds.right.min(self.width) {
                self.blend(x, y, color, shape(x as f32 + 0.5, y as f32 + 0.5));
            }
        }
    }
}

/// Signed distance from (x, y) to a rectangle with rounded corners; negative inside.
fn rounded(rect: [f32; 4], radius: f32, x: f32, y: f32) -> f32 {
    let [left, top, right, bottom] = rect;
    let half_width = (right - left) / 2.0;
    let half_height = (bottom - top) / 2.0;
    let radius = radius.min(half_width).min(half_height);
    let qx = (x - (left + right) / 2.0).abs() - (half_width - radius);
    let qy = (y - (top + bottom) / 2.0).abs() - (half_height - radius);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn local(rect: TargetRect, origin: TargetRect) -> TargetRect {
    TargetRect {
        left: rect.left - origin.left,
        top: rect.top - origin.top,
        right: rect.right - origin.left,
        bottom: rect.bottom - origin.top,
    }
}

/// How long a result's outline stays at full strength, then fades out.
const RESULT_FLASH: Duration = Duration::from_millis(250);
const RESULT_FADE: Duration = Duration::from_millis(650);
/// The light halo around the outline.
const HALO: u32 = 0xffffff;
/// Opacity of the pill's light surface over a frosted system backdrop, and on
/// its own. Either way ink text keeps at least 8:1 contrast, even over black.
pub(super) const GLASS_SURFACE: f32 = 0.72;
pub(super) const PLAIN_SURFACE: f32 = 0.94;

/// How strongly the target outline shows `elapsed` after the hint appeared:
/// fully while working or asking, and once the request has `ended` a brief
/// flash that fades out.
pub(super) fn outline_opacity(ended: bool, elapsed: Duration) -> f32 {
    if !ended {
        return 1.0;
    }
    let fading = elapsed.saturating_sub(RESULT_FLASH);
    (1.0 - fading.as_secs_f32() / RESULT_FADE.as_secs_f32()).clamp(0.0, 1.0)
}

/// Coverage of the band between distances `inner` and `outer` from a shape's edge.
fn band(distance: f32, inner: f32, outer: f32) -> f32 {
    (distance - inner + 0.5)
        .min(outer - distance + 0.5)
        .clamp(0.0, 1.0)
}

fn edges(rect: TargetRect) -> [f32; 4] {
    [rect.left, rect.top, rect.right, rect.bottom].map(|edge| edge as f32)
}

/// The pill window: the shadow outside the pill, a faint ink keyline, the light
/// surface at `surface` opacity and the status dot in `dot`. Text goes in
/// [`text_boxes`] afterwards.
pub(super) fn paint_pill(
    companion: &Companion,
    metrics: &Metrics,
    dot: u32,
    surface: f32,
) -> Canvas {
    let window = companion.shadow;
    let mut canvas = Canvas::new(window.width(), window.height());
    let area = local(window, window);
    let pill = local(companion.pill, window);
    let bounds = edges(pill);
    let radius = (pill.height() as f32 / 2.0).min(metrics.max_corner_radius as f32);
    let keyline = (metrics.border as f32 / 2.0).max(1.0).round();
    let shadow = |offset: f32, blur: f32, opacity: f32| {
        move |x: f32, y: f32| {
            let outside = (0.5 + rounded(bounds, radius, x, y)).clamp(0.0, 1.0);
            let distance = rounded(bounds, radius, x, y - offset);
            opacity * (1.0 - smoothstep(-blur, blur, distance)) * outside
        }
    };
    let offset = metrics.shadow_offset as f32;
    canvas.shape(
        area,
        0x000000,
        shadow(offset, metrics.shadow as f32 - offset, 0.16),
    );
    canvas.shape(area, 0x000000, shadow(offset / 2.0, offset, 0.10));
    canvas.shape(pill, INK, |x, y| {
        band(rounded(bounds, radius, x, y), -keyline, 0.0) * 0.16
    });
    let inner = [
        bounds[0] + keyline,
        bounds[1] + keyline,
        bounds[2] - keyline,
        bounds[3] - keyline,
    ];
    canvas.shape(pill, SURFACE, |x, y| {
        (0.5 - rounded(inner, radius - keyline, x, y)).clamp(0.0, 1.0) * surface
    });
    let center_x = (pill.left + metrics.padding) as f32 + metrics.dot as f32 / 2.0;
    let center_y = (pill.top + metrics.vertical_padding) as f32 + metrics.line_height as f32 / 2.0;
    let dot_radius = metrics.dot as f32 / 2.0;
    canvas.shape(pill, dot, |x, y| {
        (dot_radius + 0.5 - (x - center_x).hypot(y - center_y)).clamp(0.0, 1.0)
    });
    canvas
}

/// The marker window: a thin rounded outline just outside the target in
/// `color` at `opacity`, with a light halo so it shows on dark controls, and
/// the target cursor from premultiplied `cursor` pixels.
pub(super) fn paint_marker(
    marker: &Marker,
    metrics: &Metrics,
    color: u32,
    opacity: f32,
    cursor: Option<&[u32]>,
) -> Canvas {
    let window = marker.window;
    let mut canvas = Canvas::new(window.width(), window.height());
    if opacity > 0.0 {
        let target = local(marker.outline, window);
        let bounds = edges(target);
        let radius = metrics.outline_radius as f32;
        let line = metrics.border as f32;
        let halo = line + metrics.halo as f32;
        let reach = target.grown(metrics.outline_reach() + 1);
        canvas.shape(reach, HALO, |x, y| {
            band(rounded(bounds, radius, x, y), line, halo) * 0.9 * opacity
        });
        canvas.shape(reach, color, |x, y| {
            band(rounded(bounds, radius, x, y), 0.0, line) * opacity
        });
    }
    if let (Some(at), Some(pixels)) = (marker.cursor, cursor) {
        canvas.image(local(at, window), pixels);
    }
    canvas
}

/// The annotation window: each step's badge as a disc with a light halo, an earlier
/// step's in slate, the current one's in `accent` and a later one's in ink; the
/// current control's highlight ring and the arrow to it in `accent`, haloed so they
/// show on dark controls; and the note as a light box with a faint ink keyline. The
/// numbers and the note's text go in [`badge_text_box`] and [`note_text_boxes`].
pub(super) fn paint_annotations(shown: &Annotations, metrics: &Metrics, accent: u32) -> Canvas {
    let window = shown.window;
    let mut canvas = Canvas::new(window.width(), window.height());
    let halo = metrics.halo as f32;
    if let Some(ring) = shown.ring {
        let control = local(ring, window);
        let bounds = edges(control);
        let radius = metrics.outline_radius as f32;
        let inner = metrics.border as f32;
        let outer = (metrics.border + metrics.ring) as f32;
        let area = control.grown(metrics.ring_reach() + 1);
        canvas.shape(area, HALO, |x, y| {
            band(rounded(bounds, radius, x, y), inner - halo, outer + halo) * 0.9
        });
        canvas.shape(area, accent, |x, y| {
            band(rounded(bounds, radius, x, y), inner, outer)
        });
    }
    if let Some(arrow) = shown.arrow {
        let at = |(x, y): (i32, i32)| ((x - window.left) as f32, (y - window.top) as f32);
        let (from, tip) = (at(arrow.from), at(arrow.to));
        let length = (tip.0 - from.0).hypot(tip.1 - from.1).max(1.0);
        let (ux, uy) = ((tip.0 - from.0) / length, (tip.1 - from.1) / length);
        let head = metrics.arrow_head as f32;
        let base = (tip.0 - ux * head, tip.1 - uy * head);
        let wing = (uy * head / 2.0, -ux * head / 2.0);
        let corners = [
            tip,
            (base.0 + wing.0, base.1 + wing.1),
            (base.0 - wing.0, base.1 - wing.1),
        ];
        let shaft = metrics.arrow as f32 / 2.0;
        let distance = move |x: f32, y: f32| {
            (segment_distance((x, y), from, base) - shaft).min(triangle_distance((x, y), corners))
        };
        let area = TargetRect {
            left: from.0.min(tip.0) as i32,
            top: from.1.min(tip.1) as i32,
            right: from.0.max(tip.0) as i32 + 1,
            bottom: from.1.max(tip.1) as i32 + 1,
        }
        .grown(metrics.arrow_head + metrics.halo + 1);
        canvas.shape(area, HALO, |x, y| {
            (halo + 0.5 - distance(x, y)).clamp(0.0, 1.0) * 0.9
        });
        canvas.shape(area, accent, |x, y| (0.5 - distance(x, y)).clamp(0.0, 1.0));
    }
    for badge in &shown.badges {
        let disc = local(badge.at, window);
        let radius = disc.width() as f32 / 2.0 - halo;
        let (cx, cy) = (
            (disc.left + disc.right) as f32 / 2.0,
            (disc.top + disc.bottom) as f32 / 2.0,
        );
        let fill = match badge.stage {
            Stage::Earlier => SLATE,
            Stage::Current => accent,
            Stage::Later => INK,
        };
        canvas.shape(disc, HALO, |x, y| {
            (radius + halo + 0.5 - (x - cx).hypot(y - cy)).clamp(0.0, 1.0) * 0.9
        });
        canvas.shape(disc, fill, |x, y| {
            (radius + 0.5 - (x - cx).hypot(y - cy)).clamp(0.0, 1.0)
        });
    }
    if let Some(note) = shown.note {
        let area = local(note, window);
        let bounds = edges(area);
        let radius = (2 * metrics.outline_radius) as f32;
        canvas.shape(area, SURFACE, |x, y| {
            (0.5 - rounded(bounds, radius, x, y)).clamp(0.0, 1.0) * PLAIN_SURFACE
        });
        canvas.shape(area, INK, |x, y| {
            band(rounded(bounds, radius, x, y), -1.0, 0.0) * 0.24
        });
    }
    canvas
}

/// Where a badge's number, `width` pixels wide, goes in the annotation window: centred
/// on the badge.
pub(super) fn badge_text_box(badge: &Badge, window: TargetRect, width: i32) -> TargetRect {
    let disc = local(badge.at, window);
    let left = (disc.left + disc.right - width) / 2;
    TargetRect {
        left,
        right: left + width + 1,
        ..disc
    }
}

/// Where each of `lines` lines of the note's text goes in the annotation window.
pub(super) fn note_text_boxes(
    shown: &Annotations,
    metrics: &Metrics,
    lines: usize,
) -> Vec<TargetRect> {
    let Some(note) = shown.note.map(|note| local(note, shown.window)) else {
        return Vec::new();
    };
    (0..lines as i32)
        .map(|line| {
            let top = note.top + metrics.vertical_padding + line * metrics.line_height;
            TargetRect {
                left: note.left + metrics.note_padding,
                top,
                right: note.right - metrics.note_padding,
                bottom: (top + metrics.line_height).min(note.bottom),
            }
        })
        .collect()
}

/// Distance from `point` to the segment from `a` to `b`.
fn segment_distance(point: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let along =
        ((point.0 - a.0) * dx + (point.1 - a.1) * dy) / (dx * dx + dy * dy).max(f32::EPSILON);
    let along = along.clamp(0.0, 1.0);
    (point.0 - a.0 - along * dx).hypot(point.1 - a.1 - along * dy)
}

/// Signed distance from `point` to a triangle's edges, negative inside: the farthest
/// it is outside any edge.
fn triangle_distance(point: (f32, f32), corners: [(f32, f32); 3]) -> f32 {
    (0..3)
        .map(|index| {
            let (a, b, c) = (
                corners[index],
                corners[(index + 1) % 3],
                corners[(index + 2) % 3],
            );
            let length = (b.0 - a.0).hypot(b.1 - a.1).max(f32::EPSILON);
            let normal = ((b.1 - a.1) / length, (a.0 - b.0) / length);
            let side = |p: (f32, f32)| (p.0 - a.0) * normal.0 + (p.1 - a.1) * normal.1;
            if side(c) > 0.0 {
                -side(point)
            } else {
                side(point)
            }
        })
        .fold(f32::MIN, f32::max)
}

/// Where each of `lines` lines of text goes in the pill window: one line
/// height apart, starting after the dot and ending at the pill's padding.
pub(super) fn text_boxes(
    companion: &Companion,
    metrics: &Metrics,
    lines: usize,
) -> Vec<TargetRect> {
    let pill = local(companion.pill, companion.shadow);
    (0..lines as i32)
        .map(|line| {
            let top = pill.top + metrics.vertical_padding + line * metrics.line_height;
            TargetRect {
                left: pill.left + metrics.text_inset(),
                top,
                right: pill.right - metrics.padding,
                bottom: top + metrics.line_height,
            }
        })
        .collect()
}

/// [`text_boxes`] with the Details link's room kept free on the right.
pub(super) fn text_boxes_ending(
    companion: &Companion,
    metrics: &Metrics,
    lines: usize,
    details_room: i32,
) -> Vec<TargetRect> {
    text_boxes(companion, metrics, lines)
        .into_iter()
        .map(|line| TargetRect {
            right: line.right - details_room,
            ..line
        })
        .collect()
}

/// The Details link's word.
pub(super) const DETAILS_TEXT: &str = "Details";

/// The Details link's place in the pill window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DetailsBox {
    /// The separator, the word and the space around them: the clickable area.
    pub link: TargetRect,
    /// Where the word itself goes.
    pub text: TargetRect,
}

/// Where the Details link sits at the end of the pill: a hairline after the text,
/// then the word, before the pill's padding, centred down its height.
pub(super) fn details_box(companion: &Companion, metrics: &Metrics, text_width: i32) -> DetailsBox {
    let pill = local(companion.pill, companion.shadow);
    let right = pill.right - metrics.padding;
    let text_left = right - text_width.max(0);
    let separator = text_left - metrics.details_padding - metrics.details_separator;
    let top = pill.top + (pill.height() - metrics.line_height) / 2;
    DetailsBox {
        link: TargetRect {
            left: separator,
            top: pill.top + metrics.vertical_padding,
            right,
            bottom: pill.bottom - metrics.vertical_padding,
        },
        text: TargetRect {
            left: text_left,
            top,
            right,
            bottom: top + metrics.line_height,
        },
    }
}

/// Draws the hairline between the pill's text and its Details link.
pub(super) fn paint_details(canvas: &mut Canvas, at: &DetailsBox) {
    for y in at.link.top..at.link.bottom {
        canvas.blend(at.link.left, y, INK, 0.16);
    }
}

/// Draws the underline of the Details word at `y`.
pub(super) fn paint_underline(canvas: &mut Canvas, at: TargetRect, y: i32) {
    for x in at.left..at.right {
        canvas.blend(x, y, SIGNAL_ORANGE, 0.9);
    }
}

/// An invisible hit area: every pixel at the lowest alpha, so a layered window
/// takes the mouse over all of it while nothing shows.
pub(super) fn hit_area(width: i32, height: i32) -> Canvas {
    let mut canvas = Canvas::new(width, height);
    canvas.pixels.fill(0x0100_0000);
    canvas
}

#[cfg(test)]
mod tests {
    use super::{
        super::layout::{companion, marker},
        *,
    };

    const ACCENT: u32 = 0xcc5120;
    const DOT: u32 = 0x2f8a57;
    const DESKTOP: TargetRect = TargetRect {
        left: 0,
        top: 0,
        right: 1600,
        bottom: 900,
    };
    const TARGET: TargetRect = TargetRect {
        left: 600,
        top: 500,
        right: 760,
        bottom: 540,
    };

    fn opaque(color: u32) -> u32 {
        0xff00_0000 | color
    }

    fn pill(dpi: u32, lines: usize, surface: f32) -> (Companion, Metrics, Canvas) {
        let metrics = Metrics::at_dpi(dpi);
        let size = metrics.pill_size(metrics.max_text_width() / 2, lines);
        let placed = companion(DESKTOP, None, None, size, &metrics).unwrap();
        let canvas = paint_pill(&placed, &metrics, DOT, surface);
        (placed, metrics, canvas)
    }

    #[test]
    fn paints_a_light_pill_with_a_status_dot_and_a_soft_shadow() {
        for dpi in [96, 144] {
            let (placed, metrics, canvas) = pill(dpi, 1, 1.0);
            assert_eq!(
                (canvas.width, canvas.height),
                (placed.shadow.width(), placed.shadow.height())
            );
            let pill = local(placed.pill, placed.shadow);
            let middle = (pill.top + pill.bottom) / 2;
            assert_eq!(
                canvas.pixel((pill.left + pill.right) / 2, middle),
                opaque(SURFACE)
            );
            let dot_x = pill.left + metrics.padding + metrics.dot / 2;
            assert_eq!(canvas.pixel(dot_x, middle), opaque(DOT));
            let corner = canvas.pixel(pill.left, pill.top) >> 24;
            assert!(corner < 128, "the corner is rounded, alpha {corner}");
            let below = canvas.pixel(
                (pill.left + pill.right) / 2,
                pill.bottom + metrics.shadow_offset,
            );
            assert!(
                (8..128).contains(&(below >> 24)),
                "shadow alpha {}",
                below >> 24
            );
            assert_eq!(below & 0x00ff_ffff, 0, "the shadow is a dark tint");
        }
    }

    #[test]
    fn a_frosted_pill_lets_the_backdrop_through_without_shadow_inside() {
        for surface in [GLASS_SURFACE, PLAIN_SURFACE] {
            let (placed, _, canvas) = pill(96, 1, surface);
            let pill = local(placed.pill, placed.shadow);
            let centre = canvas.pixel((pill.left + pill.right) / 2, (pill.top + pill.bottom) / 2);
            let alpha = centre >> 24;
            assert_eq!(alpha, (surface * 255.0).round() as u32);
            let expected = (SURFACE & 0xff) * alpha / 255;
            assert_eq!(centre & 0xff, expected, "no shadow darkens the inside");
        }
    }

    #[test]
    fn text_coverage_tints_the_pill_in_ink() {
        let (placed, metrics, mut canvas) = pill(96, 1, GLASS_SURFACE);
        let at = text_boxes(&placed, &metrics, 1)[0];
        let index = (at.top * canvas.width + at.left) as usize;
        let mut coverage = vec![0; canvas.pixels.len()];
        coverage[index] = 255;
        canvas.tint(&coverage, INK);
        assert_eq!(canvas.pixel(at.left, at.top), opaque(INK));
        assert_ne!(canvas.pixel(at.left + 1, at.top), opaque(INK));
    }

    #[test]
    fn draws_a_thin_haloed_rounded_outline_outside_the_target_and_the_cursor() {
        for dpi in [96, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let marked = marker(TARGET, DESKTOP, &[DESKTOP], true, &metrics).unwrap();
            let side = metrics.cursor as usize;
            let cursor = vec![opaque(0x654321); side * side];
            let canvas = paint_marker(&marked, &metrics, ACCENT, 1.0, Some(&cursor));
            let target = local(marked.target, marked.window);
            let y = target.top + target.height() / 4;
            for x in [target.left - 1, target.left - metrics.border] {
                assert_eq!(
                    canvas.pixel(x, y),
                    opaque(ACCENT),
                    "line at {x} ({dpi} dpi)"
                );
            }
            let halo = canvas.pixel(target.left - metrics.outline_reach(), y);
            assert_eq!(halo >> 24, 230, "light halo at {dpi} dpi");
            assert_eq!(
                canvas.pixel(target.left, y),
                0,
                "the control stays uncovered"
            );
            let corner = canvas.pixel(target.left - 1, target.top - 1);
            assert!(corner >> 24 < 255, "the outline's corners are rounded");
            let at = local(marked.cursor.unwrap(), marked.window);
            assert_eq!(canvas.pixel(at.left + 4, at.top + 4), opaque(0x654321));
        }
    }

    #[test]
    fn a_target_at_the_screen_edge_keeps_its_outline_on_every_side() {
        for dpi in [96, 144] {
            let metrics = Metrics::at_dpi(dpi);
            for target in [
                DESKTOP,
                TargetRect {
                    left: 1554,
                    top: 0,
                    right: 1600,
                    bottom: 30,
                },
            ] {
                let marked = marker(target, DESKTOP, &[DESKTOP], false, &metrics).unwrap();
                let canvas = paint_marker(&marked, &metrics, ACCENT, 1.0, None);
                let on_screen = |x: i32, y: i32| {
                    let (sx, sy) = (x + marked.window.left, y + marked.window.top);
                    (DESKTOP.left..DESKTOP.right).contains(&sx)
                        && (DESKTOP.top..DESKTOP.bottom).contains(&sy)
                };
                let t = local(marked.target, marked.window);
                let (mid_x, mid_y) = ((t.left + t.right) / 2, (t.top + t.bottom) / 2);
                let colored = |points: Vec<(i32, i32)>| {
                    points
                        .into_iter()
                        .any(|(x, y)| on_screen(x, y) && canvas.pixel(x, y) == opaque(ACCENT))
                };
                let span = metrics.outline_reach() + 1;
                assert!(
                    colored((t.left - span..t.left + span).map(|x| (x, mid_y)).collect()),
                    "left"
                );
                assert!(
                    colored(
                        (t.right - span..t.right + span)
                            .map(|x| (x, mid_y))
                            .collect()
                    ),
                    "right"
                );
                assert!(
                    colored((t.top - span..t.top + span).map(|y| (mid_x, y)).collect()),
                    "top"
                );
                assert!(
                    colored(
                        (t.bottom - span..t.bottom + span)
                            .map(|y| (mid_x, y))
                            .collect()
                    ),
                    "bottom"
                );
            }
        }
    }

    #[test]
    fn a_result_outline_flashes_then_fades_out() {
        let at = |ms| outline_opacity(true, Duration::from_millis(ms));
        assert_eq!(at(0), 1.0);
        assert_eq!(at(250), 1.0);
        assert!((0.4..0.6).contains(&at(575)));
        assert_eq!(at(900), 0.0);
        assert_eq!(at(5_000), 0.0);
        assert_eq!(outline_opacity(false, Duration::from_secs(60)), 1.0);
        let metrics = Metrics::at_dpi(96);
        let marked = marker(TARGET, DESKTOP, &[DESKTOP], false, &metrics).unwrap();
        let faded = paint_marker(&marked, &metrics, ACCENT, 0.0, None);
        assert!(faded.pixels.iter().all(|&pixel| pixel == 0));
    }

    #[test]
    fn details_room_keeps_the_word_inside_the_ending_pill() {
        for dpi in [96, 120, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let word = 42;
            let room = metrics.details_room(word);
            let size = metrics.ending_pill_size(metrics.max_text_width_with_details(word), 2);
            let placed = companion(DESKTOP, None, None, size, &metrics).unwrap();
            let at = details_box(&placed, &metrics, word);
            let pill = local(placed.pill, placed.shadow);
            assert_eq!(at.link.right, pill.right - metrics.padding, "{dpi} DPI");
            assert_eq!(at.text.width(), word, "{dpi} DPI");
            assert_eq!(
                at.link.left,
                at.text.left - metrics.details_padding - metrics.details_separator,
                "{dpi} DPI"
            );
            assert_eq!(
                (at.link.top, at.link.bottom),
                (
                    pill.top + metrics.vertical_padding,
                    pill.bottom - metrics.vertical_padding
                ),
                "{dpi} DPI"
            );
            assert!(
                ((at.text.top + metrics.line_height / 2) - (pill.top + pill.bottom) / 2).abs() <= 1,
                "{dpi} DPI: the word is centred"
            );
            assert_eq!(
                pill.right - metrics.padding - room,
                at.link.left - metrics.details_gap,
                "{dpi} DPI: the text stops a gap before the separator"
            );
        }
    }

    #[test]
    fn the_details_separator_is_a_hairline_before_the_word() {
        let metrics = Metrics::at_dpi(96);
        let size = metrics.ending_pill_size(metrics.max_text_width_with_details(42), 1);
        let placed = companion(DESKTOP, None, None, size, &metrics).unwrap();
        let at = details_box(&placed, &metrics, 42);
        let mut canvas = Canvas::new(placed.shadow.width(), placed.shadow.height());
        paint_details(&mut canvas, &at);
        let y = (at.link.top + at.link.bottom) / 2;
        let line = canvas.pixel(at.link.left, y);
        assert!(line >> 24 > 0, "the separator is drawn");
        assert_eq!(canvas.pixel(at.link.left + 1, y), 0, "one pixel wide");
        assert_eq!(
            canvas.pixel(at.link.left, at.link.top - 1),
            0,
            "inside the pill"
        );
    }

    #[test]
    fn text_boxes_sit_inside_the_pill_after_the_dot() {
        for dpi in [96, 144] {
            for lines in [1, 2] {
                let (placed, metrics, canvas) = pill(dpi, lines, 1.0);
                let boxes = text_boxes(&placed, &metrics, lines);
                assert_eq!(boxes.len(), lines);
                let pill = local(placed.pill, placed.shadow);
                for line in &boxes {
                    assert_eq!(line.height(), metrics.line_height);
                    assert!(line.left > pill.left + metrics.padding + metrics.dot);
                    assert_eq!(line.right, pill.right - metrics.padding);
                    for (x, y) in [(line.left, line.top), (line.right - 1, line.bottom - 1)] {
                        assert_eq!(canvas.pixel(x, y) >> 24, 255, "({x}, {y}) at {dpi} dpi");
                    }
                }
                assert_eq!(
                    boxes[lines - 1].bottom + metrics.vertical_padding,
                    pill.bottom
                );
            }
        }
    }

    fn guide(current: usize) -> (Annotations, Metrics) {
        let metrics = Metrics::at_dpi(96);
        let label = companion(DESKTOP, Some(TARGET), None, (180, 28), &metrics).unwrap();
        let targets = [
            Some(TargetRect {
                left: 40,
                top: 60,
                right: 100,
                bottom: 84,
            }),
            Some(TARGET),
            Some(TargetRect {
                left: 1200,
                top: 700,
                right: 1300,
                bottom: 730,
            }),
        ];
        let shown = super::super::annotation::annotate(
            DESKTOP,
            &label,
            &targets,
            current,
            metrics.note_size(120, 1),
            &metrics,
        )
        .unwrap();
        (shown, metrics)
    }

    #[test]
    fn badges_show_earlier_steps_dimmed_and_the_current_one_in_the_accent() {
        let (shown, metrics) = guide(1);
        let canvas = paint_annotations(&shown, &metrics, ACCENT);
        let fills: Vec<u32> = shown
            .badges
            .iter()
            .map(|badge| {
                let disc = local(badge.at, shown.window);
                canvas.pixel((disc.left + disc.right) / 2, (disc.top + disc.bottom) / 2)
            })
            .collect();
        assert_eq!(fills, [opaque(SLATE), opaque(ACCENT), opaque(INK)]);
    }

    #[test]
    fn the_current_control_gets_a_haloed_ring_and_stays_uncovered() {
        let (shown, metrics) = guide(1);
        let canvas = paint_annotations(&shown, &metrics, ACCENT);
        let control = local(TARGET, shown.window);
        let y = (control.top + control.bottom) / 2;
        let ring = control.left - metrics.border - metrics.ring / 2;
        assert_eq!(canvas.pixel(ring, y), opaque(ACCENT));
        let halo = canvas.pixel(control.left - metrics.ring_reach(), y);
        assert_eq!(halo >> 24, 230, "light halo");
        assert_eq!(canvas.pixel((control.left + control.right) / 2, y), 0);
    }

    #[test]
    fn the_arrow_is_drawn_from_the_label_to_the_ring() {
        let (shown, metrics) = guide(1);
        let canvas = paint_annotations(&shown, &metrics, ACCENT);
        let arrow = shown.arrow.unwrap();
        for share in [0.1, 0.5, 0.95] {
            let x = arrow.from.0 + ((arrow.to.0 - arrow.from.0) as f32 * share) as i32;
            let y = arrow.from.1 + ((arrow.to.1 - arrow.from.1) as f32 * share) as i32;
            let pixel = canvas.pixel(x - shown.window.left, y - shown.window.top);
            assert_eq!(pixel, opaque(ACCENT), "{share} of the way at ({x}, {y})");
        }
    }

    #[test]
    fn the_note_is_a_light_box_with_its_lines_inside_the_padding() {
        let (shown, metrics) = guide(1);
        let canvas = paint_annotations(&shown, &metrics, ACCENT);
        let note = local(shown.note.unwrap(), shown.window);
        let centre = canvas.pixel((note.left + note.right) / 2, (note.top + note.bottom) / 2);
        assert_eq!(centre >> 24, (PLAIN_SURFACE * 255.0).round() as u32);
        let boxes = note_text_boxes(&shown, &metrics, 2);
        assert_eq!(boxes.len(), 2);
        for line in boxes {
            assert_eq!(line.left, note.left + metrics.note_padding);
            assert_eq!(line.right, note.right - metrics.note_padding);
            assert!(line.bottom <= note.bottom, "{line:?} in {note:?}");
        }
    }

    #[test]
    fn a_badge_number_is_centred_on_its_disc() {
        let (shown, _) = guide(0);
        let badge = shown.badges[0];
        let at = badge_text_box(&badge, shown.window, 8);
        let disc = local(badge.at, shown.window);
        assert_eq!((at.top, at.bottom), (disc.top, disc.bottom));
        assert!(((at.left + at.right) - (disc.left + disc.right)).abs() <= 1);
    }
}
