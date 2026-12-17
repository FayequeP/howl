//! Where a guide's annotations go: a numbered badge on each step's control and, for
//! the current step, a highlight ring, an arrow from the label and a short note.

use super::{contract::TargetRect, label::Metrics, layout::Companion};

/// Where a step stands in the guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    /// Done already, so its badge is dimmed.
    Earlier,
    Current,
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Badge {
    pub at: TargetRect,
    /// The step's number, counting from 1.
    pub number: usize,
    pub stage: Stage,
}

/// A straight arrow from the label to the current step's ring, tip at `to`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Arrow {
    pub from: (i32, i32),
    pub to: (i32, i32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Annotations {
    pub badges: Vec<Badge>,
    /// The current step's control, pulled in from the work area's edges so the ring
    /// drawn just outside it stays in the work area.
    pub ring: Option<TargetRect>,
    pub arrow: Option<Arrow>,
    /// The current step's note, beside its control.
    pub note: Option<TargetRect>,
    /// Everything above: the annotation window.
    pub window: TargetRect,
}

/// The annotations for a guide whose steps point at `targets`, the user on step
/// `current`, with the companion at `label` and the current step's note `note` pixels
/// in size. Everything stays in `work`. The arrow starts at the pill's edge. A step
/// whose control is not on screen, or not on this work area, gets no badge; the others
/// go on the first corner of their ring that is clear of the arrowhead and of earlier
/// badges, else just beside the arrowhead, else the nearest clear spot around the
/// ring's top-left corner. The note goes beside the current control, clear of it, the
/// label, the badges and the arrow when space allows, else clear of the control, else
/// wherever it fits. `None` when nothing is on screen.
pub(super) fn annotate(
    work: TargetRect,
    label: &Companion,
    targets: &[Option<TargetRect>],
    current: usize,
    note: (i32, i32),
    metrics: &Metrics,
) -> Option<Annotations> {
    let reach = metrics.ring_reach();
    let visible = |index: usize| {
        targets
            .get(index)
            .copied()
            .flatten()
            .and_then(|target| target.intersection(work))
            .map(|target| pulled_in(target, work, reach))
    };
    let ring = visible(current);
    let pill = label.pill;
    let arrow = ring.and_then(|ring| {
        let outer = ring.grown(reach);
        if pill.intersection(outer.grown(metrics.gap)).is_some() {
            return None;
        }
        let from = nearest(pill, centre(outer));
        let to = nearest(outer, from);
        let length = f64::from(to.0 - from.0).hypot(f64::from(to.1 - from.1));
        (length >= f64::from(2 * metrics.arrow_head)).then_some(Arrow { from, to })
    });
    let head = arrow.map(|arrow| {
        let (x, y) = arrow.to;
        rect(x, y, x + 1, y + 1).grown(metrics.arrow_head + metrics.halo + 1)
    });
    let side = metrics.badge;
    let mut badges: Vec<Badge> = Vec::new();
    for index in 0..targets.len() {
        let Some(outer) = visible(index).map(|ring| ring.grown(reach)) else {
            continue;
        };
        if work.width() < side || work.height() < side {
            break;
        }
        let half = side / 2;
        let corners = [
            (outer.left - half, outer.top - half),
            (outer.right - half, outer.top - half),
            (outer.left - half, outer.bottom - half),
            (outer.right - half, outer.bottom - half),
        ];
        let beside_head = head.map_or([None; 4], |head| {
            let (x, y) = centre(head);
            [
                (head.left - side, y - half),
                (head.right, y - half),
                (x - half, head.top - side),
                (x - half, head.bottom),
            ]
            .map(Some)
        });
        let (x, y) = corners[0];
        let around = (1..=4).flat_map(|reach: i32| {
            (-reach..=reach).flat_map(move |dx| {
                (-reach..=reach)
                    .filter(move |dy| dx.abs().max(dy.abs()) == reach)
                    .map(move |dy| (x + dx * side, y + dy * side))
            })
        });
        let spots: Vec<TargetRect> = corners
            .into_iter()
            .chain(beside_head.into_iter().flatten())
            .chain(around)
            .map(|(left, top)| clamped(rect(left, top, left + side, top + side), work))
            .collect();
        let off_head =
            |spot: &&TargetRect| head.is_none_or(|head| spot.intersection(head).is_none());
        let apart = |spot: &&TargetRect| {
            off_head(spot)
                && badges
                    .iter()
                    .all(|badge| spot.intersection(badge.at).is_none())
        };
        let at = *spots
            .iter()
            .find(apart)
            .or_else(|| spots.iter().find(off_head))
            .unwrap_or(&spots[0]);
        badges.push(Badge {
            at,
            number: index + 1,
            stage: match index.cmp(&current) {
                std::cmp::Ordering::Less => Stage::Earlier,
                std::cmp::Ordering::Equal => Stage::Current,
                std::cmp::Ordering::Greater => Stage::Later,
            },
        });
    }
    let note = ring.map(|ring| {
        let size = (note.0.min(work.width()), note.1.min(work.height()));
        let mut avoid: Vec<TargetRect> = badges.iter().map(|badge| badge.at).collect();
        avoid.push(label.bounds());
        place_note(work, ring.grown(reach + metrics.gap), size, &avoid, arrow)
    });
    let arrow_room = arrow.map(|arrow| {
        let (from, to) = (arrow.from, arrow.to);
        rect(
            from.0.min(to.0),
            from.1.min(to.1),
            from.0.max(to.0) + 1,
            from.1.max(to.1) + 1,
        )
        .grown(metrics.arrow_head + metrics.halo)
    });
    let window = ring
        .map(|ring| ring.grown(reach + 1))
        .into_iter()
        .chain(badges.iter().map(|badge| badge.at))
        .chain(note)
        .chain(arrow_room)
        .reduce(TargetRect::union)?
        .intersection(work)?;
    Some(Annotations {
        badges,
        ring,
        arrow,
        note,
        window,
    })
}

const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> TargetRect {
    TargetRect {
        left,
        top,
        right,
        bottom,
    }
}

/// `target` pulled in from any edge of `work` closer than `by`, unless that leaves
/// nothing of it.
fn pulled_in(target: TargetRect, work: TargetRect, by: i32) -> TargetRect {
    let inner = work.grown(-by);
    let pulled = rect(
        target.left.max(inner.left),
        target.top.max(inner.top),
        target.right.min(inner.right),
        target.bottom.min(inner.bottom),
    );
    if pulled.width() > 0 && pulled.height() > 0 {
        pulled
    } else {
        target
    }
}

fn centre(area: TargetRect) -> (i32, i32) {
    ((area.left + area.right) / 2, (area.top + area.bottom) / 2)
}

/// The point of `area`'s edge or inside nearest to `point`.
fn nearest(area: TargetRect, point: (i32, i32)) -> (i32, i32) {
    (
        point.0.clamp(area.left, area.right - 1),
        point.1.clamp(area.top, area.bottom - 1),
    )
}

/// `area` moved the least way into `work`, which it must fit.
fn clamped(area: TargetRect, work: TargetRect) -> TargetRect {
    let left = area.left.min(work.right - area.width()).max(work.left);
    let top = area.top.min(work.bottom - area.height()).max(work.top);
    rect(left, top, left + area.width(), top + area.height())
}

/// The note beside `keep` (the control and room around it): right of it, else left,
/// below or above, each centred on it and moved into `work`.
fn place_note(
    work: TargetRect,
    keep: TargetRect,
    (width, height): (i32, i32),
    avoid: &[TargetRect],
    arrow: Option<Arrow>,
) -> TargetRect {
    let (x, y) = centre(keep);
    let candidates = [
        (keep.right, y - height / 2),
        (keep.left - width, y - height / 2),
        (x - width / 2, keep.bottom),
        (x - width / 2, keep.top - height),
    ]
    .map(|(left, top)| clamped(rect(left, top, left + width, top + height), work));
    let off_control = |note: &&TargetRect| note.intersection(keep).is_none();
    let clear = |note: &&TargetRect| {
        off_control(note)
            && avoid
                .iter()
                .all(|other| note.intersection(*other).is_none())
            && arrow.is_none_or(|arrow| !crosses(arrow, **note))
    };
    *candidates
        .iter()
        .find(clear)
        .or_else(|| candidates.iter().find(off_control))
        .unwrap_or(&candidates[0])
}

/// Whether the arrow's line passes through `area`.
fn crosses(arrow: Arrow, area: TargetRect) -> bool {
    let (x0, y0) = (f64::from(arrow.from.0), f64::from(arrow.from.1));
    let (dx, dy) = (f64::from(arrow.to.0) - x0, f64::from(arrow.to.1) - y0);
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for (step, low, high) in [
        (dx, f64::from(area.left) - x0, f64::from(area.right) - x0),
        (dy, f64::from(area.top) - y0, f64::from(area.bottom) - y0),
    ] {
        if step == 0.0 {
            if low > 0.0 || high < 0.0 {
                return false;
            }
        } else {
            let (a, b) = (low / step, high / step);
            enter = enter.max(a.min(b));
            leave = leave.min(a.max(b));
        }
    }
    enter <= leave
}

#[cfg(test)]
mod tests {
    use super::{super::layout::companion, *};
    use crate::overlay::label::fit_lines;

    const WORK: TargetRect = rect(0, 0, 1920, 1040);
    const NOTE: (i32, i32) = (160, 28);

    fn metrics() -> Metrics {
        Metrics::at_dpi(96)
    }

    /// The label where the overlay puts it for `target`.
    fn label_for(work: TargetRect, target: TargetRect) -> Companion {
        companion(work, Some(target), None, (180, 28), &metrics()).unwrap()
    }

    /// A label that is all pill, at `at`.
    fn pill_at(at: TargetRect) -> Companion {
        Companion {
            pill: at,
            shadow: at,
            wolf: None,
        }
    }

    fn inside(area: TargetRect, work: TargetRect) -> bool {
        area.intersection(work) == Some(area)
    }

    /// What every guide layout keeps to: everything in the work area and the
    /// window, and the arrow ending on the current control's ring.
    fn assert_kept(shown: &Annotations, work: TargetRect) {
        assert!(inside(shown.window, work), "{shown:?}");
        for badge in &shown.badges {
            assert!(inside(badge.at, work), "{badge:?}");
            assert!(inside(badge.at, shown.window), "{badge:?}");
        }
        let note = shown.note.expect("the current step has a note");
        assert!(inside(note, work), "{note:?}");
        assert!(inside(note, shown.window), "{note:?}");
        let ring = shown.ring.expect("the current step has a ring");
        assert!(inside(ring.grown(metrics().ring_reach()), work), "{ring:?}");
        if let Some(arrow) = shown.arrow {
            let outer = ring.grown(metrics().ring_reach());
            assert_eq!(nearest(outer, arrow.to), arrow.to, "{arrow:?}");
            for point in [arrow.from, arrow.to] {
                assert!(inside(
                    rect(point.0, point.1, point.0 + 1, point.1 + 1),
                    work
                ));
            }
        }
    }

    fn show(targets: &[Option<TargetRect>], current: usize) -> Annotations {
        let target = targets[current].unwrap();
        let shown = annotate(
            WORK,
            &label_for(WORK, target),
            targets,
            current,
            NOTE,
            &metrics(),
        )
        .unwrap();
        assert_kept(&shown, WORK);
        shown
    }

    #[test]
    fn steps_are_numbered_in_order_and_earlier_ones_are_dimmed() {
        let file = rect(20, 40, 60, 64);
        let save_as = rect(24, 120, 220, 148);
        let later = rect(600, 500, 700, 530);
        let shown = show(&[Some(file), Some(save_as), Some(later)], 1);
        let stages: Vec<_> = shown.badges.iter().map(|b| (b.number, b.stage)).collect();
        assert_eq!(
            stages,
            [(1, Stage::Earlier), (2, Stage::Current), (3, Stage::Later)]
        );
        assert_eq!(shown.ring, Some(save_as));
    }

    #[test]
    fn a_step_not_on_screen_keeps_its_number_but_gets_no_badge() {
        let file = rect(20, 40, 60, 64);
        let shown = show(&[Some(file), None], 0);
        let numbers: Vec<_> = shown.badges.iter().map(|b| b.number).collect();
        assert_eq!(numbers, [1]);
        let shown = annotate(
            WORK,
            &pill_at(rect(900, 8, 1100, 94)),
            &[None, Some(file)],
            1,
            NOTE,
            &metrics(),
        )
        .unwrap();
        let numbers: Vec<_> = shown.badges.iter().map(|b| b.number).collect();
        assert_eq!(numbers, [2]);
    }

    #[test]
    fn the_badge_sits_on_the_rings_top_left_corner() {
        let target = rect(600, 500, 700, 530);
        let shown = show(&[Some(target)], 0);
        let reach = metrics().ring_reach();
        let badge = shown.badges[0].at;
        assert_eq!(
            centre(badge),
            (target.left - reach, target.top - reach),
            "{badge:?}"
        );
    }

    #[test]
    fn the_note_goes_right_of_the_control_centred_on_it() {
        let target = rect(600, 500, 700, 530);
        let note = show(&[Some(target)], 0).note.unwrap();
        let m = metrics();
        assert_eq!(note.left, target.right + m.ring_reach() + m.gap);
        assert_eq!(centre(note).1, centre(target).1);
    }

    #[test]
    fn a_control_at_the_right_edge_keeps_its_note_off_it_in_the_work_area() {
        let target = rect(1840, 500, 1920, 530);
        let shown = show(&[Some(target)], 0);
        let note = shown.note.unwrap();
        assert_eq!(note.intersection(target.grown(metrics().gap)), None);
        assert!(
            shown.ring.unwrap().right < WORK.right,
            "the ring is pulled in"
        );
    }

    #[test]
    fn a_tall_control_gets_its_note_beside_it_in_the_work_area() {
        for target in [rect(300, -200, 600, 1400), rect(0, 0, 400, 1040)] {
            let shown = show(&[Some(target)], 0);
            let note = shown.note.unwrap();
            assert_eq!(note.intersection(target), None, "{target:?} -> {note:?}");
        }
    }

    #[test]
    fn a_control_filling_the_work_area_still_gets_a_note_in_it() {
        let shown = annotate(
            WORK,
            &pill_at(rect(900, 8, 1100, 94)),
            &[Some(WORK)],
            0,
            NOTE,
            &metrics(),
        )
        .unwrap();
        assert!(inside(shown.note.unwrap(), WORK));
        assert_eq!(shown.arrow, None, "the label is on the control");
    }

    #[test]
    fn a_note_wider_than_the_work_area_is_cut_to_fit_it() {
        let narrow = rect(0, 0, 120, 400);
        let target = rect(10, 300, 50, 320);
        let shown = annotate(
            narrow,
            &pill_at(rect(0, 0, 120, 86)),
            &[Some(target)],
            0,
            (300, 46),
            &metrics(),
        )
        .unwrap();
        assert_eq!(shown.note.unwrap().width(), 120);
        assert!(inside(shown.note.unwrap(), narrow));
    }

    #[test]
    fn the_arrow_runs_from_the_label_to_the_ring() {
        let target = rect(600, 500, 700, 530);
        let label = label_for(WORK, target);
        let shown = show(&[Some(target)], 0);
        let arrow = shown.arrow.unwrap();
        assert_eq!(
            nearest(label.pill, arrow.from),
            arrow.from,
            "starts on the label"
        );
        assert!(arrow.to.1 < target.top, "ends above the control: {arrow:?}");
    }

    #[test]
    fn the_note_never_crosses_the_arrow_or_covers_the_label_when_there_is_room() {
        let m = metrics();
        for left in (0..1920).step_by(53) {
            for top in (0..1040).step_by(41) {
                let target = rect(left, top, left + 120, top + 32);
                let label = label_for(WORK, target);
                let shown = annotate(WORK, &label, &[Some(target)], 0, NOTE, &m).unwrap();
                assert_kept(&shown, WORK);
                let note = shown.note.unwrap();
                assert_eq!(note.intersection(target), None, "{target:?}");
                assert_eq!(note.intersection(label.bounds()), None, "{target:?}");
                if let Some(arrow) = shown.arrow {
                    assert!(!crosses(arrow, note), "{target:?}");
                }
            }
        }
    }

    #[test]
    fn everything_stays_in_a_monitor_left_of_the_primary_at_150_percent() {
        let m = Metrics::at_dpi(144);
        let work = rect(-1920, 40, 0, 1040);
        for target in [
            rect(-1920, 40, -1880, 70),
            rect(-60, 1000, 0, 1040),
            rect(-1000, -100, -900, 2000),
        ] {
            let label = companion(work, Some(target), None, (270, 43), &m).unwrap();
            let shown = annotate(work, &label, &[Some(target)], 0, (240, 43), &m).unwrap();
            assert!(inside(shown.window, work), "{target:?}");
            assert!(inside(shown.note.unwrap(), work), "{target:?}");
            assert!(inside(shown.badges[0].at, work), "{target:?}");
        }
    }

    #[test]
    fn nothing_is_drawn_when_no_step_is_on_screen() {
        let away = rect(5000, 5000, 5100, 5030);
        assert_eq!(
            annotate(
                WORK,
                &pill_at(rect(900, 8, 1100, 94)),
                &[Some(away), None],
                0,
                NOTE,
                &metrics()
            ),
            None
        );
    }

    #[test]
    fn a_long_note_wraps_to_two_lines_that_fit_in_its_box() {
        let m = metrics();
        let measure = |text: &str| 7 * text.chars().count() as i32;
        let note = "2. Choose \"Save a copy of this document under another name\" near the bottom";
        let lines = fit_lines(note, m.note_text_width, measure);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('\u{2026}'), "{lines:?}");
        let widest = lines.iter().map(|line| measure(line)).max().unwrap();
        let (width, height) = m.note_size(widest, lines.len());
        for line in &lines {
            assert!(measure(line) + 2 * m.note_padding <= width, "{line}");
        }
        assert_eq!(height, 2 * m.line_height + 2 * m.vertical_padding);
    }

    /// Whether the arrowhead, from its tip back one head length, runs under `badge`.
    fn head_under(arrow: Arrow, badge: TargetRect, metrics: &Metrics) -> bool {
        let (dx, dy) = (
            f64::from(arrow.to.0 - arrow.from.0),
            f64::from(arrow.to.1 - arrow.from.1),
        );
        let length = dx.hypot(dy);
        let back = f64::from(metrics.arrow_head) / length;
        let base = (
            arrow.to.0 - (dx * back).round() as i32,
            arrow.to.1 - (dy * back).round() as i32,
        );
        crosses(
            Arrow {
                from: base,
                to: arrow.to,
            },
            badge,
        )
    }

    #[test]
    fn no_badge_ever_covers_the_arrowhead_or_another_badge() {
        let mut checked = 0;
        for (dpi, work, pill, note) in [
            (96, rect(0, 0, 1024, 720), (180, 28), NOTE),
            (144, rect(0, 0, 1536, 1080), (444, 42), (227, 42)),
        ] {
            let m = Metrics::at_dpi(dpi);
            let px = |logical: i32| logical * dpi as i32 / 96;
            for left in (0..work.right).step_by(23) {
                for top in (0..work.bottom).step_by(19) {
                    let opener = rect(left, top, left + px(46), top + px(24));
                    let item = rect(left, top + px(24), left + px(176), top + px(52));
                    for (targets, current) in
                        [(vec![Some(opener)], 0), (vec![Some(opener), Some(item)], 1)]
                    {
                        let Some(at) = targets[current].and_then(|t| t.intersection(work)) else {
                            continue;
                        };
                        let label = companion(work, Some(at), None, pill, &m).unwrap();
                        let shown = annotate(work, &label, &targets, current, note, &m).unwrap();
                        checked += 1;
                        for (index, badge) in shown.badges.iter().enumerate() {
                            if let Some(arrow) = shown.arrow {
                                assert!(
                                    !head_under(arrow, badge.at, &m),
                                    "{dpi} DPI: badge {} covers the head for {targets:?}",
                                    badge.number
                                );
                            }
                            for other in &shown.badges[index + 1..] {
                                assert_eq!(
                                    badge.at.intersection(other.at),
                                    None,
                                    "{dpi} DPI: badges overlap for {targets:?}"
                                );
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 10_000, "{checked}");
    }

    #[test]
    fn adjacent_steps_at_the_work_area_edge_keep_separate_badges() {
        let m = metrics();
        let work = rect(0, 0, 1024, 720);
        let pairs = [
            (rect(0, 0, 40, 24), rect(0, 24, 180, 54)),
            (rect(0, 0, 140, 16), rect(0, 16, 140, 32)),
            (rect(984, 0, 1024, 24), rect(844, 24, 1024, 54)),
            (rect(0, 680, 60, 720), rect(60, 680, 120, 720)),
        ];
        for (first, second) in pairs {
            for current in [0, 1] {
                let targets = [Some(first), Some(second)];
                let label = label_for(work, targets[current].unwrap());
                let shown = annotate(work, &label, &targets, current, NOTE, &m).unwrap();
                let [one, two] = shown.badges[..] else {
                    panic!("two badges: {shown:?}");
                };
                assert_eq!(one.at.intersection(two.at), None, "{first:?} {second:?}");
                assert!(inside(one.at, work) && inside(two.at, work));
            }
        }
    }

    #[test]
    fn the_arrow_starts_on_the_pill_not_beside_the_wolf() {
        let m = metrics();
        let work = rect(0, 0, 1024, 720);
        for left in (0..1024).step_by(31) {
            for top in (0..720).step_by(29) {
                let target = rect(left, top, left + 46, top + 24);
                let label = companion(work, Some(target), None, (310, 46), &m).unwrap();
                let shown = annotate(work, &label, &[Some(target)], 0, (96, 28), &m).unwrap();
                if let Some(arrow) = shown.arrow {
                    assert_eq!(nearest(label.pill, arrow.from), arrow.from, "{target:?}");
                }
            }
        }
    }

    /// Every badge apart from the others and the arrowhead, for small controls in each
    /// corner of the work area at 100% and 150%, one or two steps.
    #[test]
    fn badges_stay_apart_and_off_the_arrowhead_in_every_corner_at_150_percent() {
        let mut checked = 0;
        for (dpi, work, pill, note) in [
            (96, rect(0, 0, 1024, 720), (296, 28), NOTE),
            (144, rect(0, 0, 1536, 1080), (444, 42), (227, 42)),
            (144, rect(0, 0, 1024, 720), (444, 42), (227, 42)),
        ] {
            let m = Metrics::at_dpi(dpi);
            for size in [12, 24, 36, 48] {
                for x in [work.left, work.right - size, work.right - 2 * size] {
                    for y in [work.top, work.bottom - size, work.bottom - 2 * size] {
                        let first = rect(x, y, x + size, y + size);
                        let below = rect(x, y + size, x + size, y + 2 * size);
                        let beside = rect(x + size, y, x + 2 * size, y + size);
                        for (targets, current) in [
                            (vec![Some(first)], 0),
                            (vec![Some(first), Some(below)], 1),
                            (vec![Some(first), Some(beside)], 1),
                        ] {
                            let Some(at) = targets[current].and_then(|t| t.intersection(work))
                            else {
                                continue;
                            };
                            let label = companion(work, Some(at), None, pill, &m).unwrap();
                            let Some(shown) = annotate(work, &label, &targets, current, note, &m)
                            else {
                                continue;
                            };
                            checked += 1;
                            for (index, badge) in shown.badges.iter().enumerate() {
                                assert!(inside(badge.at, work), "{dpi} {targets:?}");
                                if let Some(arrow) = shown.arrow {
                                    assert!(
                                        !head_under(arrow, badge.at, &m),
                                        "{dpi} DPI: badge {} covers the head for {targets:?}",
                                        badge.number
                                    );
                                }
                                for other in &shown.badges[index + 1..] {
                                    assert_eq!(
                                        badge.at.intersection(other.at),
                                        None,
                                        "{dpi} DPI: badges overlap for {targets:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(checked > 200, "{checked}");
    }

    #[test]
    fn the_reported_150_percent_corner_layouts_keep_head_and_badges_clear() {
        let m = Metrics::at_dpi(144);
        let work = rect(0, 0, 1536, 1080);
        let corner = rect(1500, 1044, 1536, 1080);
        let label = companion(work, Some(corner), None, (444, 42), &m).unwrap();
        let shown = annotate(work, &label, &[Some(corner)], 0, (227, 42), &m).unwrap();
        let arrow = shown.arrow.unwrap();
        assert!(!head_under(arrow, shown.badges[0].at, &m), "{shown:?}");
        let pair = [
            Some(rect(1500, 1000, 1536, 1036)),
            Some(rect(1500, 1036, 1536, 1072)),
        ];
        let label = companion(work, pair[1], None, (444, 42), &m).unwrap();
        let shown = annotate(work, &label, &pair, 1, (227, 42), &m).unwrap();
        assert_eq!(shown.badges[0].at.intersection(shown.badges[1].at), None);
        let left = rect(0, 0, 1024, 720);
        let pair = [Some(rect(0, 667, 32, 691)), Some(rect(0, 691, 32, 715))];
        let label = companion(left, pair[1], None, (444, 42), &m).unwrap();
        let shown = annotate(left, &label, &pair, 1, (227, 42), &m).unwrap();
        assert_eq!(shown.badges[0].at.intersection(shown.badges[1].at), None);
    }
}
