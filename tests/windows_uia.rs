#![cfg(windows)]

use std::{
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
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
$remove = New-Object Windows.Forms.Button
$remove.Text = 'Remove'
$remove.Dock = 'Bottom'
$remove.Add_Click({ $remove.Dispose(); $form.Text = 'Zipline removed control' })
$form.Controls.Add($edit)
$form.Controls.Add($button)
$form.Controls.Add($remove)
[Windows.Forms.Application]::Run($form)
"#;

/// A second live `NativeUi` session in the same process can make UI Automation drop
/// the first session's events, so these tests, which cargo runs on parallel threads
/// of one process, take turns.
static ONE_SESSION: Mutex<()> = Mutex::new(());

fn one_session() -> MutexGuard<'static, ()> {
    ONE_SESSION.lock().unwrap_or_else(PoisonError::into_inner)
}

struct TestWindow(Child);

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn native_invoke_verifies_a_window_title_transition_but_not_an_unchanged_window() {
    let _session = one_session();
    let window = TestWindow(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", FIXTURE])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a separate native Windows Forms fixture"),
    );
    let pid = window.0.id();
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut reader, mut events, mut executor) = loop {
        match NativeUi::for_process(pid) {
            Ok(adapters) => break adapters,
            Err(error) if Instant::now() >= deadline => {
                panic!("fixture window is unavailable: {error}")
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    };
    let mut run = |name, timeout| {
        let target = reader
            .snapshot()
            .elements
            .into_iter()
            .find(|element| element.role == Role::Button && element.name == name)
            .expect("the real UIA tree exposes the fixture button")
            .reference;
        events.discard_pending();
        let receipt = executor
            .execute(
                &Action {
                    target,
                    operation: Operation::Invoke,
                },
                Route::BackgroundOnly,
            )
            .expect("dispatch InvokePattern");
        EventVerifier.verify(receipt, &mut events, timeout)
    };
    let timeout = Duration::from_secs(2);
    let start = Instant::now();
    assert_eq!(run("Apply", timeout), Verification::Verified);
    assert!(start.elapsed() < timeout, "elapsed: {:?}", start.elapsed());
    assert_eq!(
        run("Apply", Duration::from_millis(300)),
        Verification::Unknown
    );
    assert_eq!(run("Remove", timeout), Verification::Verified);
}

#[test]
fn native_value_pattern_produces_verifiable_evidence_and_invalidates_old_refs() {
    let _session = one_session();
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

const SECRET_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Zipline password fixture'
$secret = New-Object Windows.Forms.TextBox
$secret.AccessibleName = 'Zipline secret'
$secret.UseSystemPasswordChar = $true
$secret.Text = 'hunter2'
$secret.Dock = 'Top'
$notes = New-Object Windows.Forms.TextBox
$notes.AccessibleName = 'Zipline notes'
$notes.Text = 'visible notes'
$notes.Dock = 'Bottom'
$form.Controls.Add($secret)
$form.Controls.Add($notes)
[Windows.Forms.Application]::Run($form)
"#;

#[test]
fn password_fields_are_never_read_or_typed_into() {
    let _session = one_session();
    let window = TestWindow(
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                SECRET_FIXTURE,
            ])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a native Windows Forms password fixture"),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut reader, _events, mut executor) = loop {
        match NativeUi::for_process(window.0.id()) {
            Ok(adapters) => break adapters,
            Err(error) if Instant::now() >= deadline => {
                panic!("fixture window is unavailable: {error}")
            }
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    };
    let snapshot = reader.snapshot();
    let field = |name: &str| {
        snapshot
            .elements
            .iter()
            .find(|element| element.role == Role::Edit && element.name == name)
            .unwrap_or_else(|| panic!("{name} is in the tree: {snapshot:?}"))
            .reference
    };
    assert_eq!(
        reader.value(field("Zipline notes")).as_deref(),
        Some("visible notes")
    );
    assert_eq!(reader.value(field("Zipline secret")).as_deref(), Some(""));

    let set = |target| Action {
        target,
        operation: Operation::SetValue("typed by zipline".into()),
    };
    assert_eq!(
        executor.execute(&set(field("Zipline secret")), Route::BackgroundOnly),
        Err(ActionError::Unavailable)
    );
    assert_eq!(
        executor.take_password_refusal(),
        Some(zipline::safety::secret_field::PasswordRefused)
    );
    assert!(
        executor
            .execute(&set(field("Zipline notes")), Route::BackgroundOnly)
            .is_ok()
    );
    assert_eq!(executor.take_password_refusal(), None);
    assert_eq!(
        reader.value(field("Zipline notes")).as_deref(),
        Some("typed by zipline")
    );
}
