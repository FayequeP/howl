use super::contract::TargetRect;

const GAP: i32 = 8;
pub(super) const BORDER: i32 = 3;
/// The label is this wide unless its text needs more room.
pub(super) const LABEL_WIDTH: i32 = 340;
/// Text that would need a wider label than this is shortened with an ellipsis.
pub(super) const MAX_LABEL_WIDTH: i32 = 720;
/// The wolf companion is drawn at this size, in physical pixels.
pub(super) const WOLF_SIZE: i32 = 48;
/// Space between the wolf and the label.
const WOLF_GAP: i32 = 4;

pub(super) struct Layout {
    pub target: Option<TargetRect>,
    pub label: TargetRect,
    /// Absent only when no spot in the work area stays off the label and the target.
    pub wolf: Option<TargetRect>,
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

    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

pub(super) fn layout(
    target: Option<TargetRect>,
    desktop: TargetRect,
    work_area: TargetRect,
    label_width: i32,
) -> Option<Layout> {
    let area = work_area.intersection(desktop)?;
    let target = target.and_then(|rect| rect.intersection(desktop));
    let width = label_width
        .clamp(LABEL_WIDTH, MAX_LABEL_WIDTH)
        .min(area.width());
    let height = 38.min(area.height());
    let fallback_left = area.right.saturating_sub(width + GAP).max(area.left);
    let fallback_top = area.top.saturating_add(GAP).min(area.bottom - height);
    let (left, top) = target.map_or((fallback_left, fallback_top), |rect| {
        let left = rect.left.clamp(area.left, area.right - width);
        let above = rect.top.saturating_sub(height + GAP);
        let below = rect.bottom.saturating_add(GAP).max(area.top);
        if (area.top..=area.bottom - height).contains(&above) {
            (left, above)
        } else if below <= area.bottom - height {
            (left, below)
        } else {
            let right = rect.right.saturating_add(GAP).max(area.left);
            let left_side = rect
                .left
                .saturating_sub(width + GAP)
                .min(area.right - width);
            let top = rect.top.clamp(area.top, area.bottom - height);
            if right <= area.right - width {
                (right, top)
            } else if left_side >= area.left {
                (left_side, top)
            } else {
                (left, fallback_top)
            }
        }
    });
    let label = TargetRect {
        left,
        top,
        right: left + width,
        bottom: top + height,
    };
    let wolf = wolf_rect(label, target, area);
    let window = [target, wolf]
        .into_iter()
        .flatten()
        .fold(label, TargetRect::union);
    Some(Layout {
        target,
        label,
        wolf,
        window,
    })
}

/// Beside the label, else above or below it: the first of those spots that fits
/// in the work area without covering the label or the target. When none does,
/// the free spot nearest the label, if there is one.
fn wolf_rect(
    label: TargetRect,
    target: Option<TargetRect>,
    area: TargetRect,
) -> Option<TargetRect> {
    if area.width() < WOLF_SIZE || area.height() < WOLF_SIZE {
        return None;
    }
    let place = |left: i32, top: i32| {
        let left = left.clamp(area.left, area.right - WOLF_SIZE);
        let top = top.clamp(area.top, area.bottom - WOLF_SIZE);
        TargetRect {
            left,
            top,
            right: left + WOLF_SIZE,
            bottom: top + WOLF_SIZE,
        }
    };
    let free = |wolf: &TargetRect| {
        wolf.intersection(label).is_none()
            && target.is_none_or(|target| wolf.intersection(target).is_none())
    };
    let middle = label.top + (label.height() - WOLF_SIZE) / 2;
    let preferred = [
        (label.left - WOLF_GAP - WOLF_SIZE, middle),
        (label.right + WOLF_GAP, middle),
        (label.left, label.top - WOLF_GAP - WOLF_SIZE),
        (label.left, label.bottom + WOLF_GAP),
    ];
    if let Some(wolf) = preferred
        .into_iter()
        .map(|(left, top)| place(left, top))
        .find(free)
    {
        return Some(wolf);
    }
    // Any free spot can slide left and up until it meets an edge of the work
    // area, the label or the target, so trying every pair of those edges finds
    // one whenever one exists. The nearest spot to the label wins, counting the
    // gap as free space, so a spot that keeps the gap beats one that touches
    // the label or target at the same distance.
    [WOLF_GAP, 0]
        .into_iter()
        .flat_map(|spacing| {
            let mut lefts = vec![area.left, area.right - WOLF_SIZE];
            let mut tops = vec![area.top, area.bottom - WOLF_SIZE];
            for rect in [Some(label), target].into_iter().flatten() {
                lefts.extend([rect.right + spacing, rect.left - spacing - WOLF_SIZE]);
                tops.extend([rect.bottom + spacing, rect.top - spacing - WOLF_SIZE]);
            }
            tops.into_iter()
                .flat_map(move |top| lefts.clone().into_iter().map(move |left| (left, top)))
                .map(move |(left, top)| (place(left, top), spacing))
        })
        .filter(|&(wolf, spacing)| {
            let around = TargetRect {
                left: wolf.left - spacing,
                top: wolf.top - spacing,
                right: wolf.right + spacing,
                bottom: wolf.bottom + spacing,
            };
            free(&around) && free(&wolf)
        })
        .min_by_key(|&(wolf, spacing)| {
            (
                (distance(wolf, label) - spacing).max(0),
                spacing != WOLF_GAP,
            )
        })
        .map(|(wolf, _)| wolf)
}

/// Manhattan distance between the nearest edges of two rectangles.
fn distance(a: TargetRect, b: TargetRect) -> i32 {
    let dx = (b.left - a.right).max(a.left - b.right).max(0);
    let dy = (b.top - a.bottom).max(a.top - b.bottom).max(0);
    dx + dy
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

    #[test]
    fn label_sits_above_the_target_when_there_is_room() {
        let target = rect(400, 380, 520, 420);
        let desktop = rect(0, 0, 800, 600);
        let layout = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
        assert_eq!(layout.target, Some(target));
        assert_eq!(layout.label, rect(400, 334, 740, 372));
        assert_eq!(layout.wolf, Some(rect(348, 329, 396, 377)));
        assert_eq!(layout.window, rect(348, 329, 740, 420));
    }

    #[test]
    fn clips_the_outline_and_places_the_label_below_on_a_negative_origin_monitor() {
        let desktop = rect(-800, 0, 1000, 600);
        let work = rect(-800, 0, 0, 560);
        let layout = layout(Some(rect(-810, -10, -650, 20)), desktop, work, LABEL_WIDTH).unwrap();
        assert_eq!(layout.target, Some(rect(-800, 0, -650, 20)));
        assert_eq!(layout.label, rect(-800, 28, -460, 66));
        assert_eq!(layout.wolf, Some(rect(-456, 23, -408, 71)));
        assert_eq!(layout.window, rect(-800, 0, -408, 71));
    }

    #[test]
    fn tall_targets_prefer_the_right_side_then_the_left() {
        let desktop = rect(0, 0, 1200, 600);
        for (target, expected_label) in [
            (rect(400, 10, 700, 590), rect(708, 10, 1048, 48)),
            (rect(700, 10, 1000, 590), rect(352, 10, 692, 48)),
        ] {
            let layout = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
            assert_eq!(layout.label, expected_label);
            assert_eq!(layout.label.intersection(target), None);
        }
    }

    #[test]
    fn invalid_or_absent_target_renders_only_the_label() {
        let desktop = rect(0, 0, 800, 600);
        for target in [
            None,
            Some(rect(20, 20, 20, 40)),
            Some(rect(900, 10, 930, 20)),
        ] {
            let layout = layout(target, desktop, desktop, LABEL_WIDTH).unwrap();
            assert_eq!(layout.target, None);
            assert_eq!(layout.label, rect(452, 8, 792, 46));
            assert_eq!(layout.wolf, Some(rect(400, 3, 448, 51)));
            assert_eq!(layout.window, rect(400, 3, 792, 51));
        }
    }

    #[test]
    fn a_long_hint_widens_the_label_but_keeps_it_in_the_work_area() {
        let desktop = rect(0, 0, 1200, 600);
        let target = rect(1000, 300, 1100, 330);
        let wide = layout(Some(target), desktop, desktop, 520).unwrap();
        assert_eq!(wide.label, rect(680, 254, 1200, 292));
        assert_eq!(wide.label.intersection(target), None);

        let short = layout(Some(target), desktop, desktop, 80).unwrap();
        assert_eq!(short.label.width(), LABEL_WIDTH);
        let capped = layout(Some(target), desktop, desktop, 5_000).unwrap();
        assert_eq!(capped.label.width(), MAX_LABEL_WIDTH);
        let narrow = rect(0, 0, 500, 600);
        let squeezed = layout(Some(rect(100, 300, 200, 330)), narrow, narrow, 5_000).unwrap();
        assert_eq!(squeezed.label, rect(0, 254, 500, 292));
    }

    fn assert_wolf_placed(layout: &Layout, target: Option<TargetRect>, work: TargetRect) {
        let wolf = layout.wolf.expect("the wolf has room");
        assert_eq!((wolf.width(), wolf.height()), (WOLF_SIZE, WOLF_SIZE));
        assert_eq!(
            wolf.intersection(work),
            Some(wolf),
            "wolf {wolf:?} leaves {work:?}"
        );
        assert_eq!(wolf.intersection(layout.label), None);
        if let Some(target) = target {
            assert_eq!(wolf.intersection(target), None, "wolf covers {target:?}");
        }
        assert_eq!(layout.window.union(wolf), layout.window);
    }

    #[test]
    fn wolf_moves_to_the_free_side_of_the_label_at_screen_edges() {
        let desktop = rect(0, 0, 1200, 600);
        for (target, expected_label, expected_wolf) in [
            (
                rect(0, 300, 100, 330),
                rect(0, 254, 340, 292),
                rect(344, 249, 392, 297),
            ),
            (
                rect(1100, 300, 1200, 330),
                rect(860, 254, 1200, 292),
                rect(808, 249, 856, 297),
            ),
            (
                rect(600, 0, 700, 30),
                rect(600, 38, 940, 76),
                rect(548, 33, 596, 81),
            ),
            (
                rect(600, 570, 700, 600),
                rect(600, 524, 940, 562),
                rect(548, 519, 596, 567),
            ),
        ] {
            let placed = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
            assert_eq!(placed.label, expected_label);
            assert_eq!(placed.wolf, Some(expected_wolf));
            assert_wolf_placed(&placed, Some(target), desktop);
        }
    }

    #[test]
    fn wolf_stays_off_a_tall_target_on_either_side() {
        let desktop = rect(0, 0, 1200, 600);
        for (target, expected_wolf) in [
            (rect(400, 10, 700, 590), rect(1052, 5, 1100, 53)),
            (rect(700, 10, 1000, 590), rect(300, 5, 348, 53)),
        ] {
            let layout = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
            assert_eq!(layout.wolf, Some(expected_wolf));
            assert_wolf_placed(&layout, Some(target), desktop);
        }
    }

    #[test]
    fn wolf_goes_above_or_below_a_label_as_wide_as_the_work_area() {
        let narrow = rect(0, 0, 500, 600);
        let target = rect(100, 300, 200, 330);
        let layout = layout(Some(target), narrow, narrow, 5_000).unwrap();
        assert_eq!(layout.label, rect(0, 254, 500, 292));
        assert_eq!(layout.wolf, Some(rect(0, 202, 48, 250)));
        assert_wolf_placed(&layout, Some(target), narrow);
    }

    #[test]
    fn wolf_is_left_out_rather_than_covering_a_target_that_fills_the_screen() {
        let desktop = rect(0, 0, 800, 600);
        let target = rect(0, 0, 800, 600);
        let layout = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
        assert_eq!(layout.wolf, None);
        assert_eq!(layout.window, target);
    }

    #[test]
    fn wolf_stays_in_the_work_area_and_off_the_target_across_a_monitor() {
        let desktop = rect(-1920, 0, 1920, 1080);
        let work = rect(-1920, 40, 0, 1040);
        for left in (-1960..40).step_by(37) {
            for top in (0..1080).step_by(29) {
                for (width, height) in [(24, 24), (160, 32), (60, 700), (900, 120)] {
                    let target = rect(left, top, left + width, top + height);
                    let placed = layout(Some(target), desktop, work, LABEL_WIDTH).unwrap();
                    if width < 200 && height < 200 {
                        assert!(placed.wolf.is_some(), "no wolf beside {target:?}");
                    }
                    if placed.wolf.is_some() {
                        assert_wolf_placed(&placed, placed.target, work);
                    }
                }
            }
        }
    }

    #[test]
    fn wolf_finds_the_free_spot_beside_a_wide_target_just_below_the_top() {
        let desktop = rect(0, 0, 1920, 1080);
        let work = rect(0, 0, 1920, 1040);
        for top in [46, 47] {
            let target = rect(0, top, 600, top + 32);
            let placed = layout(Some(target), desktop, work, LABEL_WIDTH).unwrap();
            assert_eq!(placed.label, rect(0, top - 46, 340, top - 8));
            assert_eq!(
                placed.wolf,
                Some(rect(0, top + 32 + WOLF_GAP, 48, top + 84))
            );
            assert_wolf_placed(&placed, Some(target), work);
        }
    }

    #[test]
    fn wolf_finds_a_free_spot_beside_a_long_hint_on_a_narrow_work_area() {
        let desktop = rect(0, 0, 1000, 700);
        let work = rect(100, 40, 900, 640);
        let target = rect(60, 86, 850, 586);
        let placed = layout(Some(target), desktop, work, 700).unwrap();
        assert_eq!(placed.label, rect(100, 40, 800, 78));
        assert_wolf_placed(&placed, Some(target), work);
    }

    #[test]
    fn wolf_takes_the_nearest_free_spot_even_without_the_gap() {
        let desktop = rect(0, 0, 800, 600);
        for (target, expected_wolf) in [
            (rect(40, 46, 748, 546), rect(752, 42, 800, 90)),
            (rect(40, 46, 749, 546), rect(752, 38, 800, 86)),
            (rect(40, 46, 750, 500), rect(752, 38, 800, 86)),
        ] {
            let placed = layout(Some(target), desktop, desktop, MAX_LABEL_WIDTH).unwrap();
            assert_eq!(placed.label, rect(40, 0, 760, 38));
            assert_eq!(placed.wolf, Some(expected_wolf), "beside {target:?}");
            assert_wolf_placed(&placed, Some(target), desktop);
        }
    }

    /// Whether any spot in the work area leaves the label and target uncovered.
    fn has_free_spot(placed: &Layout, work: TargetRect) -> bool {
        (work.top..=work.bottom - WOLF_SIZE).any(|top| {
            (work.left..=work.right - WOLF_SIZE).any(|left| {
                let wolf = rect(left, top, left + WOLF_SIZE, top + WOLF_SIZE);
                wolf.intersection(placed.label).is_none()
                    && placed
                        .target
                        .is_none_or(|target| wolf.intersection(target).is_none())
            })
        })
    }

    #[test]
    fn wolf_is_only_left_out_when_no_free_spot_exists() {
        let desktop = rect(0, 0, 1000, 700);
        let work = rect(100, 40, 900, 640);
        for label_width in [LABEL_WIDTH, 700, 5_000] {
            for left in (60..940).step_by(23).chain(95..105) {
                // Labels just fit above targets that start 46 px below the work area's top.
                for top in (0..700).step_by(17).chain(80..92) {
                    for (width, height) in [(30, 30), (345, 32), (620, 40), (80, 560), (790, 500)] {
                        let target = rect(left, top, left + width, top + height);
                        let placed = layout(Some(target), desktop, work, label_width).unwrap();
                        match placed.wolf {
                            Some(_) => assert_wolf_placed(&placed, placed.target, work),
                            None => {
                                assert!(
                                    !has_free_spot(&placed, work),
                                    "wolf dropped beside {target:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
