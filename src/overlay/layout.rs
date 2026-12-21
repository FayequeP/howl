use super::{companion::cursor_tip, contract::TargetRect, label::Metrics};

/// The wolf head above the status pill, placed together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Companion {
    pub pill: TargetRect,
    /// The pill with room around it for its shadow: the pill window.
    pub shadow: TargetRect,
    /// The head centred above the pill. Absent only when the work area is too
    /// short for it.
    pub wolf: Option<TargetRect>,
}

impl Companion {
    /// Everything the companion draws on.
    pub fn bounds(&self) -> TargetRect {
        self.wolf
            .map_or(self.shadow, |wolf| self.shadow.union(wolf))
    }

    /// Where the head's top-left corner is, or would be when it is left out:
    /// the spot a drag moves and that [`companion_at`] places from.
    pub fn anchor(&self, metrics: &Metrics) -> (i32, i32) {
        let bounds = self.bounds();
        (
            bounds.left + (bounds.width() - metrics.wolf) / 2,
            bounds.top,
        )
    }
}

/// The target outline and cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Marker {
    pub target: TargetRect,
    /// The rectangle the outline is drawn just outside of: the target, pulled
    /// in from any desktop edge it touches so the outline stays on screen.
    pub outline: TargetRect,
    /// The target cursor, its tip at the target's centre.
    pub cursor: Option<TargetRect>,
    /// The target with room for the outline outside it, and the cursor.
    pub window: TargetRect,
}

impl TargetRect {
    pub(super) fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub(super) fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let rect = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (rect.width() > 0 && rect.height() > 0).then_some(rect)
    }

    pub(super) fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    pub(super) fn grown(self, by: i32) -> Self {
        Self {
            left: self.left - by,
            top: self.top - by,
            right: self.right + by,
            bottom: self.bottom + by,
        }
    }
}

/// The companion with a pill `pill` pixels in size, the head's top-left corner
/// at `origin` (see [`Companion::anchor`]) so the head stays put when the text
/// changes, or without one at the top centre of `work`. It is clamped into the
/// work area, and the head is left out when the work area is too short.
pub(super) fn companion_at(
    work: TargetRect,
    origin: Option<(i32, i32)>,
    pill: (i32, i32),
    metrics: &Metrics,
) -> Option<Companion> {
    if work.width() <= 0 || work.height() <= 0 {
        return None;
    }
    let shadow = metrics.shadow;
    let pill_width = pill.0.min(work.width() - 2 * shadow).max(1);
    let pill_height = pill.1.min(work.height() - 2 * shadow).max(1);
    let tall = metrics.wolf + metrics.wolf_gap + pill_height + shadow;
    let head = tall <= work.height() && metrics.wolf <= work.width();
    let width = if head {
        (pill_width + 2 * shadow).max(metrics.wolf)
    } else {
        pill_width + 2 * shadow
    };
    let height = if head { tall } else { pill_height + 2 * shadow };
    let (left, top) = origin.map_or(
        (
            work.left + (work.width() - width) / 2,
            work.top + metrics.gap,
        ),
        |(x, y)| (x - (width - metrics.wolf) / 2, y),
    );
    let left = left.clamp(work.left, (work.right - width).max(work.left));
    let top = top.clamp(work.top, (work.bottom - height).max(work.top));
    let pill_left = left + (width - pill_width) / 2;
    let pill_top = top + height - shadow - pill_height;
    let pill = TargetRect {
        left: pill_left,
        top: pill_top,
        right: pill_left + pill_width,
        bottom: pill_top + pill_height,
    };
    let wolf = head.then(|| {
        let wolf_left = left + (width - metrics.wolf) / 2;
        TargetRect {
            left: wolf_left,
            top,
            right: wolf_left + metrics.wolf,
            bottom: top + metrics.wolf,
        }
    });
    Some(Companion {
        pill,
        shadow: pill.grown(shadow),
        wolf,
    })
}

/// The companion where [`companion_at`] puts it, unless that covers the
/// target: then nudged just left of the target, else right of it, below it or
/// above it, whichever first stays in the work area and a gap away from the
/// target, or failing that just clear of its outline.
pub(super) fn companion(
    work: TargetRect,
    target: Option<TargetRect>,
    origin: Option<(i32, i32)>,
    pill: (i32, i32),
    metrics: &Metrics,
) -> Option<Companion> {
    let placed = companion_at(work, origin, pill, metrics)?;
    let Some(target) = target else {
        return Some(placed);
    };
    let bounds = placed.bounds();
    if bounds.intersection(target.grown(metrics.gap)).is_none() {
        return Some(placed);
    }
    let head = |left: i32, top: i32| (left + (bounds.width() - metrics.wolf) / 2, top);
    [metrics.gap, metrics.outline_reach(), 0]
        .into_iter()
        .flat_map(|spacing| {
            let keep_off = target.grown(spacing);
            [
                head(keep_off.left - bounds.width(), bounds.top),
                head(keep_off.right, bounds.top),
                head(bounds.left, keep_off.bottom),
                head(bounds.left, keep_off.top - bounds.height()),
            ]
            .into_iter()
            .filter_map(move |origin| companion_at(work, Some(origin), pill, metrics))
            .filter(move |nudged| nudged.bounds().intersection(keep_off).is_none())
        })
        .next()
        .or(Some(placed))
}

/// An ending's pill size and whether its Details link shows: the ending pill when
/// it is placed clear of `target`, where the link takes clicks, else the plain one.
pub(super) fn ending_pill(
    plain: (i32, i32),
    ending: (i32, i32),
    target: Option<TargetRect>,
    place: impl Fn((i32, i32)) -> Option<Companion>,
) -> ((i32, i32), bool) {
    let covers = target.is_some_and(|target| {
        place(ending).is_some_and(|placed| placed.pill.intersection(target).is_some())
    });
    match covers {
        true => (plain, false),
        false => (ending, true),
    }
}

/// The outline around `target`, clipped to the desktop and pulled in from any
/// edge that faces no monitor in `screens`, and with `pointer` the target
/// cursor pointing at its centre.
pub(super) fn marker(
    target: TargetRect,
    desktop: TargetRect,
    screens: &[TargetRect],
    pointer: bool,
    metrics: &Metrics,
) -> Option<Marker> {
    let target = target.intersection(desktop)?;
    let cursor = pointer.then(|| {
        let left = target.left + target.width() / 2 - cursor_tip(metrics.cursor);
        let top = target.top + target.height() / 2 - cursor_tip(metrics.cursor);
        TargetRect {
            left,
            top,
            right: left + metrics.cursor,
            bottom: top + metrics.cursor,
        }
    });
    let reach = metrics.outline_reach();
    let area = |rect: TargetRect| i64::from(rect.width()) * i64::from(rect.height());
    let covered = |strip: TargetRect| {
        screens
            .iter()
            .filter_map(|screen| screen.intersection(strip))
            .map(area)
            .sum::<i64>()
            == area(strip)
    };
    let pull = |strip: &dyn Fn(i32) -> TargetRect| {
        (0..reach).find(|&by| covered(strip(by))).unwrap_or(reach)
    };
    let TargetRect {
        left,
        top,
        right,
        bottom,
    } = target;
    let inside = TargetRect {
        left: left
            + pull(&|by| TargetRect {
                left: left + by - reach,
                right: left + by,
                ..target
            }),
        top: top
            + pull(&|by| TargetRect {
                top: top + by - reach,
                bottom: top + by,
                ..target
            }),
        right: right
            - pull(&|by| TargetRect {
                left: right - by,
                right: right - by + reach,
                ..target
            }),
        bottom: bottom
            - pull(&|by| TargetRect {
                top: bottom - by,
                bottom: bottom - by + reach,
                ..target
            }),
    };
    let outline = if inside.width() > 0 && inside.height() > 0 {
        inside
    } else {
        target
    };
    let room = outline.grown(reach);
    Some(Marker {
        target,
        outline,
        cursor,
        window: cursor.map_or(room, |cursor| room.union(cursor)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> TargetRect {
        TargetRect {
            left,
            top,
            right,
            bottom,
        }
    }

    const PILL: (i32, i32) = (100, 28);
    const WORK: TargetRect = rect(0, 0, 1920, 1040);

    /// The pill and head stay in the work area, the head sits centred just
    /// above the pill, and the shadow room surrounds the pill.
    fn assert_placed(placed: &Companion, work: TargetRect, metrics: &Metrics) {
        assert_eq!(placed.shadow, placed.pill.grown(metrics.shadow));
        assert_eq!(placed.bounds().intersection(work), Some(placed.bounds()));
        if let Some(wolf) = placed.wolf {
            assert_eq!((wolf.width(), wolf.height()), (metrics.wolf, metrics.wolf));
            assert_eq!(wolf.bottom + metrics.wolf_gap, placed.pill.top);
            assert!((wolf.left + wolf.right - placed.pill.left - placed.pill.right).abs() <= 1);
        }
    }

    fn place(target: Option<TargetRect>, origin: Option<(i32, i32)>) -> Companion {
        let metrics = Metrics::at_dpi(96);
        let placed = companion(WORK, target, origin, PILL, &metrics).unwrap();
        assert_placed(&placed, WORK, &metrics);
        placed
    }

    #[test]
    fn the_companion_sits_at_the_top_centre_of_the_work_area_by_default() {
        let placed = place(None, None);
        assert_eq!(placed.wolf, Some(rect(936, 8, 984, 56)));
        assert_eq!(placed.pill, rect(910, 58, 1010, 86));
        assert_eq!(placed.bounds(), rect(902, 8, 1018, 94));
    }

    #[test]
    fn the_top_centre_follows_the_monitor() {
        let metrics = Metrics::at_dpi(96);
        let work = rect(-1920, 40, 0, 1040);
        let placed = companion(work, None, None, PILL, &metrics).unwrap();
        assert_eq!(placed.bounds(), rect(-1018, 48, -902, 134));
        assert_placed(&placed, work, &metrics);
    }

    #[test]
    fn a_remembered_spot_is_clamped_back_into_the_work_area() {
        assert_eq!(
            place(None, Some((334, 500))).bounds(),
            rect(300, 500, 416, 586)
        );
        assert_eq!(
            place(None, Some((1900, 1000))).bounds(),
            rect(1804, 954, 1920, 1040)
        );
        assert_eq!(place(None, Some((-50, -50))).bounds(), rect(0, 0, 116, 86));
    }

    #[test]
    fn the_companion_is_nudged_off_a_target_it_would_cover() {
        let target = rect(900, 20, 1000, 60);
        let placed = place(Some(target), None);
        assert_eq!(placed.bounds(), rect(776, 8, 892, 94));
        let at_edge = place(Some(rect(0, 0, 120, 40)), Some((0, 0)));
        assert_eq!(at_edge.bounds(), rect(128, 0, 244, 86));
        let wide = place(Some(rect(0, 0, 1920, 40)), None);
        assert_eq!(wide.bounds(), rect(902, 48, 1018, 134));
    }

    #[test]
    fn the_head_stays_put_when_the_text_width_changes() {
        let metrics = Metrics::at_dpi(96);
        for dpi in [96, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let heads: Vec<_> = [(98, 28), (200, 28), (340, 46)]
                .into_iter()
                .map(|pill| {
                    companion_at(WORK, Some((300, 500)), pill, &metrics)
                        .unwrap()
                        .wolf
                })
                .collect();
            let expected = rect(300, 500, 300 + metrics.wolf, 500 + metrics.wolf);
            assert!(
                heads.iter().all(|&head| head == Some(expected)),
                "{heads:?}"
            );
        }
        let placed = place(None, Some((300, 500)));
        assert_eq!(placed.anchor(&metrics), (300, 500));
    }

    #[test]
    fn a_target_too_big_for_the_gap_still_gets_a_clear_spot_when_one_fits() {
        let metrics = Metrics::at_dpi(96);
        let work = rect(0, 0, 800, 600);
        let target = rect(0, 0, 800, 510);
        let placed = companion(work, Some(target), None, PILL, &metrics).unwrap();
        assert_eq!(placed.bounds(), rect(342, 513, 458, 599));
        assert_eq!(
            placed
                .bounds()
                .intersection(target.grown(metrics.outline_reach())),
            None
        );
        assert_placed(&placed, work, &metrics);
    }

    #[test]
    fn a_target_too_big_for_any_margin_still_gets_a_spot_off_it_when_one_fits() {
        for (dpi, work, pill, target) in [
            (96, rect(0, 0, 800, 600), PILL, rect(0, 0, 800, 512)),
            (144, rect(0, 0, 1200, 900), (150, 43), rect(0, 0, 1200, 766)),
        ] {
            let metrics = Metrics::at_dpi(dpi);
            let placed = companion(work, Some(target), None, pill, &metrics).unwrap();
            assert_eq!(placed.bounds().intersection(target), None, "{dpi} DPI");
            assert_placed(&placed, work, &metrics);
        }
    }

    #[test]
    fn a_target_elsewhere_leaves_the_companion_at_the_top() {
        assert_eq!(
            place(Some(rect(400, 600, 520, 640)), None),
            place(None, None)
        );
    }

    #[test]
    fn the_companion_stays_put_when_a_target_leaves_no_free_spot() {
        assert_eq!(place(Some(WORK), None), place(None, None));
    }

    #[test]
    fn the_head_is_left_out_of_a_work_area_too_short_for_it() {
        let metrics = Metrics::at_dpi(96);
        let strip = rect(0, 0, 800, 60);
        let placed = companion(strip, None, None, PILL, &metrics).unwrap();
        assert_eq!(placed.wolf, None);
        assert_eq!(placed.pill, rect(350, 16, 450, 44));
        assert_placed(&placed, strip, &metrics);
    }

    #[test]
    fn the_ending_pill_stays_in_the_work_area_and_off_the_target() {
        for dpi in [96, 120, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let pill = metrics.ending_pill_size(
                metrics.max_text_width_with_details(50) + metrics.details_room(50),
                2,
            );
            assert_eq!(pill.0, metrics.ending_pill_width, "{dpi} DPI");
            let target = rect(900, 0, 1100, 40);
            let placed = companion(WORK, Some(target), None, pill, &metrics).unwrap();
            assert_placed(&placed, WORK, &metrics);
            assert_eq!(
                placed.bounds().intersection(target.grown(metrics.gap)),
                None,
                "{dpi} DPI: off the target"
            );
            let narrow = rect(0, 0, 300, 600);
            let placed = companion(narrow, None, None, pill, &metrics).unwrap();
            assert_placed(&placed, narrow, &metrics);
            assert!(
                placed.pill.width() <= narrow.width(),
                "{dpi} DPI: a wide ending pill stays in a narrow work area"
            );
        }
    }

    #[test]
    fn the_ending_pill_falls_back_to_340_when_420_would_cover_the_target() {
        let metrics = Metrics::at_dpi(96);
        let work = rect(0, 0, 1280, 1040);
        let plain = metrics.pill_size(metrics.max_text_width(), 2);
        let ending = metrics.ending_pill_size(
            metrics.max_text_width_with_details(50) + metrics.details_room(50),
            2,
        );
        assert_eq!(plain.0, metrics.max_pill_width);
        assert_eq!(ending.0, metrics.ending_pill_width);
        for margin in [380, 400, 420] {
            let target = rect(margin, 0, 1280 - margin, 1040);
            let (pill, details) = ending_pill(plain, ending, Some(target), |pill| {
                companion(work, Some(target), None, pill, &metrics)
            });
            let placed = companion(work, Some(target), None, ending, &metrics).unwrap();
            assert!(
                placed.pill.intersection(target).is_some(),
                "margin {margin}: the ending pill would cover the target"
            );
            assert_eq!(pill, plain, "margin {margin}: the plain pill falls back");
            assert!(!details, "margin {margin}: no Details over the target");
            let placed = companion(work, Some(target), None, pill, &metrics).unwrap();
            assert!(
                placed.pill.intersection(target).is_none(),
                "margin {margin}: the plain pill clears the target"
            );
        }
    }

    #[test]
    fn a_wide_pill_stays_in_a_narrow_work_area() {
        let metrics = Metrics::at_dpi(96);
        let narrow = rect(0, 0, 300, 600);
        let placed = companion(narrow, None, None, (340, 46), &metrics).unwrap();
        assert_eq!(placed.pill.width(), 284);
        assert_placed(&placed, narrow, &metrics);
    }

    #[test]
    fn the_companion_stays_in_the_work_area_and_off_small_targets_across_a_monitor() {
        let metrics = Metrics::at_dpi(96);
        let work = rect(-1920, 40, 0, 1040);
        for origin in [None, Some((-1000, 300)), Some((-200, 900))] {
            for left in (-1960..40).step_by(37) {
                for top in (0..1080).step_by(29) {
                    let target = rect(left, top, left + 120, top + 32);
                    let placed = companion(work, Some(target), origin, PILL, &metrics).unwrap();
                    assert_placed(&placed, work, &metrics);
                    assert_eq!(
                        placed.bounds().intersection(target.grown(metrics.gap)),
                        None,
                        "covers {target:?} from {origin:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn every_size_scales_at_150_percent() {
        let metrics = Metrics::at_dpi(144);
        let placed = companion(WORK, None, None, (150, 43), &metrics).unwrap();
        assert_eq!(placed.pill, rect(885, 87, 1035, 130));
        assert_eq!(placed.wolf, Some(rect(924, 12, 996, 84)));
        assert_placed(&placed, WORK, &metrics);
    }

    #[test]
    fn the_marker_leaves_room_for_the_outline_and_points_the_cursor_at_the_centre() {
        let metrics = Metrics::at_dpi(96);
        let desktop = rect(0, 0, 800, 600);
        let target = rect(400, 380, 520, 420);
        let marked = marker(target, desktop, &[desktop], true, &metrics).unwrap();
        assert_eq!(marked.cursor, Some(rect(458, 398, 490, 430)));
        assert_eq!(marked.window, rect(397, 377, 523, 430));
        let plain = marker(target, desktop, &[desktop], false, &metrics).unwrap();
        assert_eq!(
            (plain.cursor, plain.window),
            (None, rect(397, 377, 523, 423))
        );
        let clipped = marker(rect(-10, -10, 30, 20), desktop, &[desktop], false, &metrics).unwrap();
        assert_eq!(clipped.target, rect(0, 0, 30, 20));
        assert_eq!(
            clipped.outline,
            rect(3, 3, 30, 20),
            "pulled in from the edges"
        );
        assert_eq!(clipped.window, rect(0, 0, 33, 23));
        assert_eq!(plain.outline, target);
        assert_eq!(
            marker(rect(900, 10, 930, 20), desktop, &[desktop], false, &metrics),
            None
        );
    }

    #[test]
    fn a_target_at_its_monitors_edge_keeps_its_outline_on_that_monitor() {
        let metrics = Metrics::at_dpi(96);
        let desktop = rect(0, 0, 3520, 1080);
        let screen = rect(1920, 180, 3520, 1080);
        let close = rect(3474, 180, 3520, 210);
        let marked = marker(
            close,
            desktop,
            &[rect(0, 0, 1920, 1080), screen],
            false,
            &metrics,
        )
        .unwrap();
        assert!(marked.window.top >= screen.top, "{:?}", marked.window);
        assert!(marked.window.right <= screen.right, "{:?}", marked.window);
    }

    #[test]
    fn a_target_beside_a_gap_between_monitors_keeps_its_outline_on_screen() {
        let desktop = rect(0, 0, 2200, 1400);
        let screens = [
            rect(0, 0, 1000, 700),
            rect(1200, 0, 2200, 700),
            rect(900, 700, 1900, 1400),
        ];
        let target = rect(1200, 200, 1360, 270);
        for dpi in [96, 144] {
            let metrics = Metrics::at_dpi(dpi);
            let marked = marker(target, desktop, &screens, false, &metrics).unwrap();
            assert_eq!(
                marked.outline,
                rect(1200 + metrics.outline_reach(), 200, 1360, 270),
                "{dpi} DPI"
            );
        }
    }

    #[test]
    fn a_target_across_two_monitors_keeps_its_whole_outline() {
        let metrics = Metrics::at_dpi(96);
        let desktop = rect(0, 0, 3840, 1080);
        let screens = [rect(0, 0, 1920, 1080), rect(1920, 0, 3840, 1080)];
        let spanning = rect(1800, 300, 2000, 340);
        let marked = marker(spanning, desktop, &screens, false, &metrics).unwrap();
        assert_eq!(marked.outline, spanning);
    }
}
