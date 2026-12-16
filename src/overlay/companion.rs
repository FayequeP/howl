use super::contract::WolfState;

/// Side of the embedded art, in pixels: 200% of the 48 px companion.
const ART_SIZE: usize = 96;

macro_rules! art {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/brand/windows/companion/companion-",
            $name,
            "-96.rgba"
        ))
    };
}

/// Straight RGBA rows, top row first, exported from the SVG masters by
/// `assets/brand/export.py`.
fn rgba(state: WolfState) -> &'static [u8] {
    match state {
        WolfState::Idle => art!("idle"),
        WolfState::Listening => art!("listening"),
        WolfState::Working => art!("working"),
        WolfState::Targeting => art!("targeting"),
        WolfState::Asking => art!("asking"),
        WolfState::Done => art!("done"),
        WolfState::NotConfirmed => art!("not-confirmed"),
        WolfState::Stopped => art!("stopped"),
        WolfState::Error => art!("error"),
    }
}

/// Side of the embedded target cursor, whose tip is at (4, 4).
const CURSOR_SIZE: usize = 64;

/// The wolf `size` pixels square as top-down premultiplied 0xAARRGGBB pixels.
pub(super) fn premultiplied(state: WolfState, size: i32) -> Vec<u32> {
    resample(rgba(state), ART_SIZE, size)
}

/// The brand's target cursor `size` pixels square, its tip at [`cursor_tip`].
pub(super) fn cursor(size: i32) -> Vec<u32> {
    resample(
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/brand/windows/cursor-64.rgba"
        )),
        CURSOR_SIZE,
        size,
    )
}

/// How far the cursor's tip sits from its top-left corner at `size` pixels.
pub(super) fn cursor_tip(size: i32) -> i32 {
    size * 4 / CURSOR_SIZE as i32
}

/// Scales square straight RGBA art `side` pixels wide to `size` pixels square
/// as top-down premultiplied 0xAARRGGBB pixels, averaged over the area each
/// pixel covers in the art, so edges stay smooth at every scale.
fn resample(art: &[u8], side: usize, size: i32) -> Vec<u32> {
    let size = usize::try_from(size).unwrap_or(0);
    let source: Vec<[f32; 4]> = art
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[r, g, b, a]| {
            let alpha = f32::from(a) / 255.0;
            [
                f32::from(r) * alpha,
                f32::from(g) * alpha,
                f32::from(b) * alpha,
                f32::from(a),
            ]
        })
        .collect();
    let spans: Vec<Vec<(usize, f32)>> = (0..size).map(|index| span(index, size, side)).collect();
    let mut pixels = Vec::with_capacity(size * size);
    for rows in &spans {
        for columns in &spans {
            let mut sum = [0.0_f32; 4];
            for &(y, wy) in rows {
                for &(x, wx) in columns {
                    let weight = wx * wy;
                    for (total, channel) in sum.iter_mut().zip(source[y * side + x]) {
                        *total += channel * weight;
                    }
                }
            }
            let [r, g, b, a] = sum.map(|channel| channel.round().clamp(0.0, 255.0) as u32);
            pixels.push((a << 24) | (r.min(a) << 16) | (g.min(a) << 8) | b.min(a));
        }
    }
    pixels
}

/// The art pixels destination pixel `index` of `size` covers, each with the
/// share of the destination pixel it fills.
fn span(index: usize, size: usize, side: usize) -> Vec<(usize, f32)> {
    let scale = side as f32 / size as f32;
    let start = index as f32 * scale;
    let end = start + scale;
    let first = start.floor() as usize;
    let last = (end.ceil() as usize).min(side);
    (first..last)
        .map(|pixel| {
            let covered = (end.min(pixel as f32 + 1.0) - start.max(pixel as f32)).max(0.0);
            (pixel, covered / scale)
        })
        .filter(|&(_, weight)| weight > 0.0)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(pixel: u32) -> u32 {
        pixel >> 24
    }

    #[test]
    fn every_state_has_a_full_square_of_art() {
        for state in WolfState::ALL {
            assert_eq!(rgba(state).len(), ART_SIZE * ART_SIZE * 4, "{state:?}");
        }
    }

    #[test]
    fn the_wolf_scales_to_each_size_with_clear_corners_and_a_solid_face() {
        for size in [48, 60, 72, 96, 120] {
            for state in WolfState::ALL {
                let pixels = premultiplied(state, size);
                let side = size as usize;
                assert_eq!(pixels.len(), side * side);
                let opaque = pixels.iter().filter(|&&pixel| alpha(pixel) == 255).count();
                assert!(
                    (side * side / 2..side * side).contains(&opaque),
                    "{state:?} at {size} has {opaque} opaque pixels"
                );
                for corner in [0, side - 1, side * (side - 1), side * side - 1] {
                    assert_eq!(alpha(pixels[corner]), 0, "{state:?} at {size}");
                }
                assert_eq!(alpha(pixels[side * side / 2 + side / 2]), 255);
                assert!(pixels.iter().all(|&pixel| {
                    let a = alpha(pixel);
                    [16, 8, 0].iter().all(|shift| (pixel >> shift) & 0xff <= a)
                }));
            }
        }
    }

    #[test]
    fn edges_are_smoothed_rather_than_keyed() {
        let pixels = premultiplied(WolfState::Idle, 48);
        assert!(pixels.iter().any(|&pixel| (1..255).contains(&alpha(pixel))));
    }

    #[test]
    fn the_cursor_tip_is_where_the_brand_puts_its_hotspot() {
        for (size, tip) in [(32, 2), (48, 3), (64, 4)] {
            assert_eq!(cursor_tip(size), tip);
            let pixels = cursor(size);
            let side = size as usize;
            assert_eq!(pixels.len(), side * side);
            let tip = tip as usize;
            assert!(
                alpha(pixels[tip * side + tip]) > 0,
                "ink at the tip at {size}"
            );
            assert_eq!(alpha(pixels[side * side - 1]), 0);
        }
    }

    #[test]
    fn states_look_different_from_each_other() {
        let all: Vec<_> = WolfState::ALL
            .iter()
            .map(|&state| premultiplied(state, 48))
            .collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let differing = a.iter().zip(b).filter(|(a, b)| a != b).count();
                assert!(differing > 40, "only {differing} pixels differ");
            }
        }
    }
}
