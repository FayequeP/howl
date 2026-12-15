#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, thread, time::Duration};
    use zipline::overlay::{
        WindowsOverlay,
        contract::{Hint, HintKind, Overlay, TargetRect, WolfState},
    };

    const USAGE: &str = "Usage: cargo run --example overlay -- <left> <top> <right> <bottom> [state]\n\
        States: idle, listening, working, targeting, asking, done, not-confirmed, stopped, error";

    let mut args = env::args().skip(1);
    let coordinates: Vec<i32> = args
        .by_ref()
        .take(4)
        .map(|arg| arg.parse())
        .collect::<Result<_, _>>()?;
    let [left, top, right, bottom] = coordinates[..] else {
        return Err(USAGE.into());
    };
    if left >= right || top >= bottom {
        return Err("Specify nonempty target bounds in physical desktop pixels".into());
    }
    let target = TargetRect {
        left,
        top,
        right,
        bottom,
    };

    let samples = [
        ("idle", WolfState::Idle, HintKind::Progress, "Ready"),
        (
            "listening",
            WolfState::Listening,
            HintKind::Progress,
            "Listening...",
        ),
        (
            "working",
            WolfState::Working,
            HintKind::Progress,
            "Thinking...",
        ),
        (
            "targeting",
            WolfState::Targeting,
            HintKind::Progress,
            "Step 2/5: Click 'Save'",
        ),
        (
            "asking",
            WolfState::Asking,
            HintKind::ConfirmationRequired,
            "Waiting for your confirmation",
        ),
        ("done", WolfState::Done, HintKind::Result, "Done"),
        (
            "not-confirmed",
            WolfState::NotConfirmed,
            HintKind::Result,
            "Not confirmed. Nothing was done.",
        ),
        ("stopped", WolfState::Stopped, HintKind::Result, "Stopped"),
        (
            "error",
            WolfState::Error,
            HintKind::Result,
            "Could not find 'Save'",
        ),
    ];

    let mut overlay = WindowsOverlay::new()?;
    let mut show = |(_, wolf, kind, text), target| {
        overlay.show_wolf(wolf, Hint { kind, text }, target);
    };
    match args.next() {
        Some(name) => {
            let sample = *samples
                .iter()
                .find(|sample| sample.0 == name)
                .ok_or(USAGE)?;
            // Result hints fade after a few seconds, so keep showing it for a capture.
            for _ in 0..20 {
                show(sample, Some(target));
                thread::sleep(Duration::from_secs(3));
            }
        }
        None => {
            for sample in samples {
                let outlined = matches!(sample.1, WolfState::Targeting | WolfState::Asking);
                println!("{}", sample.0);
                show(sample, outlined.then_some(target));
                thread::sleep(Duration::from_secs(5));
            }
        }
    }
    overlay.hide();
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The overlay example requires Windows.");
}
