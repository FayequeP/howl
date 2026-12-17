#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use howlpc::overlay::{
        WindowsOverlay,
        contract::{GuideStep, Hint, HintKind, Overlay, TargetRect, WolfState},
    };
    use std::{env, thread, time::Duration};

    const USAGE: &str = "Usage: cargo run --example overlay -- <left> <top> <right> <bottom> [sample]\n\
        Samples: idle, listening, working, targeting, paused, asking, guide, done, unverified, \
        not-confirmed, stopped, error, long, guide-open-menu, guide-in-menu, guide-three, \
        guide-long-note\n\
        The guide samples put later steps below the target, so leave room under it.";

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

    // Annotated guides as the tray shows them: a closed menu item before and after
    // "open it", a longer walk with two earlier steps, and a note too long for its box.
    // Each later step is the target moved down by twice its height.
    let below = |steps: i32| {
        let shift = steps * 2 * (bottom - top);
        Some(TargetRect {
            top: top + shift,
            bottom: bottom + shift,
            ..target
        })
    };
    let file_hint = "\"Save as\" is usually in the File menu. Say \"open it\" to open File.";
    let guides = [
        (
            "guide-open-menu",
            WolfState::Targeting,
            HintKind::ConfirmationRequired,
            file_hint,
            vec![(below(0), "Open File"), (None, "Choose \"Save as\"")],
            0,
        ),
        (
            "guide-in-menu",
            WolfState::Done,
            HintKind::Result,
            "Opened File. \"Save as\" is in this menu.",
            vec![(below(0), "Open File"), (below(1), "Choose \"Save as\"")],
            1,
        ),
        (
            "guide-three",
            WolfState::Targeting,
            HintKind::ConfirmationRequired,
            "Step 3 of 3",
            vec![
                (below(0), "Open Format"),
                (below(1), "Choose \"Font\""),
                (below(2), "Pick a size"),
            ],
            2,
        ),
        (
            "guide-long-note",
            WolfState::Targeting,
            HintKind::ConfirmationRequired,
            "Here is \"Save a copy\".",
            vec![(
                below(0),
                "\"Save a copy of this document under another name\" is here, near the bottom \
                 of the menu, below Save and above Print",
            )],
            0,
        ),
    ];

    // Only the samples that point at a control outline it.
    let outlined = |name: &str| !matches!(name, "idle" | "listening" | "working" | "paused");
    let mut overlay = WindowsOverlay::new()?;
    let mut show = |name: &str| -> Result<(), &str> {
        if let Some(&(_, wolf, kind, text)) = samples.iter().find(|sample| sample.0 == name) {
            overlay.show_wolf(wolf, Hint { kind, text }, outlined(name).then_some(target));
            return Ok(());
        }
        let (_, wolf, kind, text, steps, current) =
            guides.iter().find(|guide| guide.0 == name).ok_or(USAGE)?;
        let steps: Vec<GuideStep> = steps
            .iter()
            .map(|&(target, note)| GuideStep { target, note })
            .collect();
        overlay.show_guide(*wolf, Hint { kind: *kind, text }, &steps, *current);
        Ok(())
    };
    match args.next() {
        Some(name) => {
            // Result hints fade after a few seconds, so keep showing it for a capture.
            for _ in 0..20 {
                show(&name)?;
                thread::sleep(Duration::from_secs(3));
            }
        }
        None => {
            let names = samples.iter().map(|sample| sample.0);
            for name in names.chain(guides.iter().map(|guide| guide.0)) {
                println!("{name}");
                show(name)?;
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
