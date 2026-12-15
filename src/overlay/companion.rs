use super::contract::WolfState;

macro_rules! art {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/brand/windows/companion/companion-",
            $name,
            "-48.rgba"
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

/// The wolf as top-down 0x00RRGGBB pixels for a color-keyed window: pixels
/// that are mostly transparent become `key`, the rest are drawn opaque.
pub(super) fn keyed_pixels(state: WolfState, key: u32) -> Vec<u32> {
    rgba(state)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&pixel| {
            let [r, g, b, a] = pixel.map(u32::from);
            let color = (r << 16) | (g << 8) | b;
            if a < 128 {
                key
            } else if color == key {
                color ^ 1
            } else {
                color
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::layout::WOLF_SIZE;
    use super::*;

    const KEY: u32 = 0x00ff00ff;
    const PIXELS: usize = (WOLF_SIZE * WOLF_SIZE) as usize;

    #[test]
    fn every_state_has_a_full_square_of_art() {
        for state in WolfState::ALL {
            assert_eq!(rgba(state).len(), PIXELS * 4, "{state:?}");
            let pixels = keyed_pixels(state, KEY);
            assert_eq!(pixels.len(), PIXELS);
            let opaque = pixels.iter().filter(|&&pixel| pixel != KEY).count();
            assert!(
                (PIXELS / 2..PIXELS).contains(&opaque),
                "{state:?} has {opaque} opaque pixels"
            );
            let corners = [
                0,
                WOLF_SIZE - 1,
                PIXELS as i32 - WOLF_SIZE,
                PIXELS as i32 - 1,
            ];
            assert!(corners.iter().all(|&i| pixels[i as usize] == KEY));
        }
    }

    #[test]
    fn states_look_different_from_each_other() {
        let all: Vec<_> = WolfState::ALL
            .iter()
            .map(|&state| keyed_pixels(state, KEY))
            .collect();
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                let differing = a.iter().zip(b).filter(|(a, b)| a != b).count();
                assert!(differing > 40, "only {differing} pixels differ");
            }
        }
    }

    #[test]
    fn opaque_art_never_matches_the_transparency_key() {
        let cream = 0x00f0ebe4;
        let pixels = keyed_pixels(WolfState::Idle, cream);
        assert!(pixels.contains(&cream));
        assert!(pixels.contains(&(cream ^ 1)));
    }
}
