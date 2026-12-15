#![cfg(windows)]

use std::{
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use zipline::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Route},
    uia::{
        NativeUi,
        contract::{Role, TreeQuality, UiEvents, UiReader},
    },
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};

const FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Zipline UIA integration fixture'
$form.Width = 400
$form.Height = 200
$edit = New-Object Windows.Forms.TextBox
$edit.AccessibleName = 'Zipline test editor'
$edit.Dock = 'Top'
$button = New-Object Windows.Forms.Button
$button.Text = 'Apply'
$button.Dock = 'Bottom'
$button.Add_Click({ $form.Text = 'Zipline applied' })
$form.Controls.Add($edit)
$form.Controls.Add($button)
[Windows.Forms.Application]::Run($form)
"#;

struct TestWindow(Child);

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn native_click_verifies_a_window_title_transition_without_extra_flags() {
    let window = TestWindow(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", FIXTURE])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a separate native Windows Forms fixture"),
    );
    let pid = window.0.id();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match NativeUi::for_process(pid) {
            Ok(_) => break,
            Err(error) if Instant::now() >= deadline => {
                panic!("fixture window is unavailable: {error}")
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_zipline"))
            .args([
                "--target",
                "desktop",
                "--pid",
                &pid.to_string(),
                "--no-overlay",
                "--audit-log",
                "NUL",
                "click",
                "Apply",
            ])
            .output()
            .expect("run the native CLI")
    };
    let start = Instant::now();
    let result = run();
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("Verified: invoked Apply"));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "elapsed: {:?}",
        start.elapsed()
    );

    let unchanged = run();
    assert!(!unchanged.status.success(), "{unchanged:?}");
    assert!(
        String::from_utf8_lossy(&unchanged.stdout).contains("Unverified (Unknown): invoked Apply")
    );
}

#[test]
fn native_value_pattern_produces_verifiable_evidence_and_invalidates_old_refs() {
    let window = TestWindow(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", FIXTURE])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a separate native Windows Forms fixture"),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut reader, mut events, mut executor) = loop {
        match NativeUi::for_process(window.0.id()) {
            Ok(adapters) => break adapters,
            Err(error) if Instant::now() >= deadline => {
                panic!("fixture window is unavailable: {error}")
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    };

    let snapshot = reader.snapshot();
    assert_eq!(snapshot.quality, TreeQuality::Usable);
    let target = snapshot
        .elements
        .iter()
        .find(|element| element.role == Role::Edit && element.name == "Zipline test editor")
        .expect("the real UIA tree exposes the fixture's text box")
        .reference;
    let action = Action {
        target,
        operation: Operation::SetValue("Zipline native value".into()),
    };
    events.discard_pending();
    let receipt = executor
        .execute(&action, Route::BackgroundOnly)
        .expect("dispatch ValuePattern");
    assert_eq!(
        EventVerifier.verify(receipt, &mut events, Duration::from_secs(3)),
        Verification::Verified
    );
    assert_ne!(reader.snapshot().version, snapshot.version);
    assert_eq!(
        executor.execute(&action, Route::ForegroundAllowed),
        Err(ActionError::StaleTarget)
    );
}
