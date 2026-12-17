#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use howlpc::overlay::{
        WindowsOverlay,
        contract::{Hint, HintKind, Overlay, TargetRect, WolfState},
    };
    use std::{env, thread, time::Duration};

    const USAGE: &str = "Usage: cargo run --example overlay -- <left> <top> <right> <bottom> [sample]\n\
        Samples: idle, listening, working, targeting, paused, asking, guide, done, unverified, \
        not-confirmed, stopped, error, long";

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

    // One sample per wolf state, plus the paused, guide, unverified and long
    // texts the tray shows, so every pill colour and both line counts appear.
    let samples = [
        ("idle", WolfState::Idle, HintKind::Progress, "Ready"),
        (
            "listening",
            WolfState::Listening,
            HintKind::Progress,
            "Listening",
        ),
        (
            "working",
            WolfState::Working,
            HintKind::Progress,
            "Thinking",
        ),
        (
            "targeting",
            WolfState::Targeting,
            HintKind::Progress,
            "Clicking \"Save\"",
        ),
        (
            "paused",
            WolfState::Working,
            HintKind::Progress,
            "Paused. Continue or Stop?",
        ),
        (
            "asking",
            WolfState::Asking,
            HintKind::ConfirmationRequired,
            "Confirm in the dialog",
        ),
        (
            "guide",
            WolfState::Targeting,
            HintKind::Result,
            "\"Save as\" is usually in the File menu. Say \"open it\" to open File.",
        ),
        ("done", WolfState::Done, HintKind::Result, "Done"),
        (
            "unverified",
            WolfState::Idle,
            HintKind::Result,
            "Sent to \"OK\", but no change was confirmed.",
        ),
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
            "Failed: no \"Save\" button",
        ),
        (
            "long",
            WolfState::Error,
            HintKind::Result,
            "Failed: \"Save\" was not found in Notepad because the window closed before \
             the click, so nothing was changed",
        ),
    ];

    // Only the samples that point at a control outline it.
    let outlined = |name: &str| !matches!(name, "idle" | "listening" | "working" | "paused");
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
                show(sample, outlined(sample.0).then_some(target));
                thread::sleep(Duration::from_secs(3));
            }
        }
        None => {
            for sample in samples {
                println!("{}", sample.0);
                show(sample, outlined(sample.0).then_some(target));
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
