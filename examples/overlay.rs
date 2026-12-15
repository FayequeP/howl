#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, thread, time::Duration};
    use zipline::overlay::{
        WindowsOverlay,
        contract::{Hint, HintKind, Overlay, TargetRect},
    };

    let coordinates: Vec<i32> = env::args()
        .skip(1)
        .map(|arg| arg.parse())
        .collect::<Result<_, _>>()?;
    let [left, top, right, bottom] = coordinates[..] else {
        return Err("Usage: cargo run --example overlay -- <left> <top> <right> <bottom>".into());
    };
    if left >= right || top >= bottom {
        return Err("Specify nonempty target bounds in physical desktop pixels".into());
    }

    let mut overlay = WindowsOverlay::new()?;
    overlay.show_target(
        Hint {
            kind: HintKind::Progress,
            text: "Step 2/5: Click 'Save'",
        },
        TargetRect {
            left,
            top,
            right,
            bottom,
        },
    );
    thread::sleep(Duration::from_secs(60));
    overlay.hide();
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The overlay example requires Windows.");
}
