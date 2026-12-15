use super::contract::TargetRect;

const GAP: i32 = 8;
pub(super) const BORDER: i32 = 3;
/// The label is this wide unless its text needs more room.
pub(super) const LABEL_WIDTH: i32 = 340;
/// Text that would need a wider label than this is shortened with an ellipsis.
pub(super) const MAX_LABEL_WIDTH: i32 = 720;

pub(super) struct Layout {
    pub target: Option<TargetRect>,
    pub label: TargetRect,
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
    Some(Layout {
        target,
        label,
        window: target.map_or(label, |rect| rect.union(label)),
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

    #[test]
    fn label_sits_above_the_target_when_there_is_room() {
        let target = rect(400, 380, 520, 420);
        let desktop = rect(0, 0, 800, 600);
        let layout = layout(Some(target), desktop, desktop, LABEL_WIDTH).unwrap();
        assert_eq!(layout.target, Some(target));
        assert_eq!(layout.label, rect(400, 334, 740, 372));
        assert_eq!(layout.window, rect(400, 334, 740, 420));
    }

    #[test]
    fn clips_the_outline_and_places_the_label_below_on_a_negative_origin_monitor() {
        let desktop = rect(-800, 0, 1000, 600);
        let work = rect(-800, 0, 0, 560);
        let layout = layout(Some(rect(-810, -10, -650, 20)), desktop, work, LABEL_WIDTH).unwrap();
        assert_eq!(layout.target, Some(rect(-800, 0, -650, 20)));
        assert_eq!(layout.label, rect(-800, 28, -460, 66));
        assert_eq!(layout.window, rect(-800, 0, -460, 66));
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
            assert_eq!(layout.window, layout.label);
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
}
