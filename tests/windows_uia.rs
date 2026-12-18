#![cfg(windows)]

use howlpc::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Route},
    safety::{contract::Impact, typing_impact},
    uia::{
        NativeUi,
        contract::{Role, TreeQuality, UiEvents, UiReader},
    },
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};
use std::{
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

const FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl UIA integration fixture'
$form.Width = 400
$form.Height = 200
$edit = New-Object Windows.Forms.TextBox
$edit.AccessibleName = 'Howl test editor'
$edit.Dock = 'Top'
$button = New-Object Windows.Forms.Button
$button.Text = 'Apply'
$button.Dock = 'Bottom'
$button.Add_Click({ $form.Text = 'Howl applied' })
$remove = New-Object Windows.Forms.Button
$remove.Text = 'Remove'
$remove.Dock = 'Bottom'
$remove.Add_Click({ $remove.Dispose(); $form.Text = 'Howl removed control' })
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
        .find(|element| element.role == Role::Edit && element.name == "Howl test editor")
        .expect("the real UIA tree exposes the fixture's text box")
        .reference;
    let action = Action {
        target,
        operation: Operation::SetValue("Howl native value".into()),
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
$form.Text = 'Howl password fixture'
$secret = New-Object Windows.Forms.TextBox
$secret.AccessibleName = 'Howl secret'
$secret.UseSystemPasswordChar = $true
$secret.Text = 'hunter2'
$secret.Dock = 'Top'
$notes = New-Object Windows.Forms.TextBox
$notes.AccessibleName = 'Howl notes'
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
        reader.value(field("Howl notes")).as_deref(),
        Some("visible notes")
    );
    assert_eq!(reader.value(field("Howl secret")).as_deref(), Some(""));

    let set = |target| Action {
        target,
        operation: Operation::SetValue("typed by howl".into()),
    };
    assert_eq!(
        executor.execute(&set(field("Howl secret")), Route::BackgroundOnly),
        Err(ActionError::Unavailable)
    );
    assert_eq!(
        executor.take_password_refusal(),
        Some(howlpc::safety::secret_field::PasswordRefused)
    );
    assert!(
        executor
            .execute(&set(field("Howl notes")), Route::BackgroundOnly)
            .is_ok()
    );
    assert_eq!(executor.take_password_refusal(), None);
    assert_eq!(
        reader.value(field("Howl notes")).as_deref(),
        Some("typed by howl")
    );
}

const DOCUMENT_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl document fixture'
$empty = New-Object Windows.Forms.RichTextBox
$empty.AccessibleName = 'Howl empty document'
$empty.Dock = 'Top'
$filled = New-Object Windows.Forms.RichTextBox
$filled.AccessibleName = 'Howl filled document'
$filled.Text = 'Notes to keep'
$filled.Dock = 'Bottom'
$form.Controls.Add($empty)
$form.Controls.Add($filled)
[Windows.Forms.Application]::Run($form)
"#;

#[test]
fn typing_into_a_document_asks_only_when_it_holds_text() {
    let _session = one_session();
    let window = TestWindow(
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                DOCUMENT_FIXTURE,
            ])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a native Windows Forms document fixture"),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let (mut reader, _events, _executor) = loop {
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
            .find(|element| element.name == name)
            .unwrap_or_else(|| panic!("{name} is in the tree: {snapshot:?}"))
            .reference
    };
    let typed = Operation::SetValue("Hello".into());
    let empty = field("Howl empty document");
    let filled = field("Howl filled document");
    assert_eq!(
        typing_impact(&typed, &mut reader, empty),
        Impact::Routine,
        "{:?}",
        reader.value(empty)
    );
    assert_eq!(
        typing_impact(&typed, &mut reader, filled),
        Impact::Delete,
        "{:?}",
        reader.value(filled)
    );
    assert!(!reader.is_save_file_name(empty));
}

fn launch(fixture: &str) -> TestWindow {
    TestWindow(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", fixture])
            .stdout(Stdio::null())
            .spawn()
            .expect("launch a native Windows Forms fixture"),
    )
}

fn until<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(100));
    }
}

const DIALOG_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl dialog owner fixture'
$open = New-Object Windows.Forms.Button
$open.Text = 'Open dialog'
$open.Add_Click({
    $dialog = New-Object Windows.Forms.Form
    $dialog.Text = 'Howl fixture dialog'
    $ok = New-Object Windows.Forms.Button
    $ok.Text = 'Close dialog'
    $ok.Add_Click({ $this.FindForm().Close() })
    $dialog.Controls.Add($ok)
    $dialog.Show($form)
})
$form.Controls.Add($open)
[Windows.Forms.Application]::Run($form)
"#;

/// After OK closes a dialog the scope followed, such as Notepad's Font dialog, the next
/// read is of the window the dialog came from, not of the closed dialog.
#[test]
fn the_scope_goes_back_to_the_window_when_a_followed_dialog_closes() {
    use howlpc::{app::driver::window::WindowScope, core::contract::Scope};
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::HSTRING};

    let _session = one_session();
    let _window = launch(DIALOG_FIXTURE);
    let owner_title = "Howl dialog owner fixture";
    let owner = until("the fixture window opens", || {
        unsafe { FindWindowW(None, &HSTRING::from(owner_title)) }.ok()
    });
    let mut scope = WindowScope::attach(owner, owner_title.into()).expect("attach");
    let click = |scope: &mut WindowScope, name: &str| {
        let element = until(name, || {
            scope
                .snapshot()
                .elements
                .into_iter()
                .find(|element| element.role == Role::Button && element.name == name)
        });
        let action = Action {
            target: element.reference,
            operation: Operation::Invoke,
        };
        scope.before_action(&action, &element);
        scope
            .execute(&action, Route::BackgroundOnly)
            .expect("dispatch InvokePattern");
    };

    click(&mut scope, "Open dialog");
    until("the dialog opens", || {
        (!howlpc::app::driver::window::dialogs_of(owner).is_empty()).then_some(())
    });
    assert_eq!(
        scope.follow_dialog().as_deref(),
        Some("Howl fixture dialog")
    );
    assert_ne!(scope.window(), owner);

    click(&mut scope, "Close dialog");
    until("the dialog closes", || {
        howlpc::app::driver::window::dialogs_of(owner)
            .is_empty()
            .then_some(())
    });
    let snapshot = scope.snapshot();
    assert_eq!(scope.window(), owner);
    assert_eq!(scope.title().as_deref(), Some(owner_title));
    assert!(
        snapshot
            .elements
            .iter()
            .any(|element| element.name == "Open dialog"),
        "{snapshot:?}"
    );
}

/// A double click opens a dialog the same way a click does: the dialog is followed.
#[test]
fn a_double_click_that_opens_a_dialog_is_followed_like_click() {
    use howlpc::{app::driver::window::WindowScope, core::contract::Scope};
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::HSTRING};

    let _session = one_session();
    let _window = launch(DIALOG_FIXTURE);
    let owner_title = "Howl dialog owner fixture";
    let owner = until("the fixture window opens", || {
        unsafe { FindWindowW(None, &HSTRING::from(owner_title)) }.ok()
    });
    let mut scope = WindowScope::attach(owner, owner_title.into()).expect("attach");
    let element = until("Open dialog", || {
        scope
            .snapshot()
            .elements
            .into_iter()
            .find(|element| element.role == Role::Button && element.name == "Open dialog")
    });
    let action = Action {
        target: element.reference,
        operation: Operation::DoubleClick,
    };
    scope.before_action(&action, &element);
    scope
        .execute(&action, Route::BackgroundOnly)
        .expect("dispatch the double click");
    until("the dialog opens", || {
        (!howlpc::app::driver::window::dialogs_of(owner).is_empty()).then_some(())
    });
    assert_eq!(
        scope.follow_dialog().as_deref(),
        Some("Howl fixture dialog"),
        "a double click's dialog is followed like a click's"
    );
}

/// Ctrl+A in an editor changes only its selection, and Delete only its text: neither
/// changes the window. The focused control's text state is how a planner key press is
/// seen to work.
#[test]
fn a_text_controls_state_changes_with_its_selection() {
    use windows::{
        Win32::{
            System::{
                Com::{
                    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                },
                Variant::VARIANT,
            },
            UI::{
                Accessibility::{
                    CUIAutomation8, IUIAutomation, IUIAutomationTextPattern, TreeScope_Descendants,
                    UIA_NamePropertyId, UIA_TextPatternId,
                },
                WindowsAndMessaging::FindWindowW,
            },
        },
        core::{BSTR, HSTRING},
    };

    let _session = one_session();
    let _window = launch(DOCUMENT_FIXTURE);
    let form = until("the fixture window opens", || {
        unsafe { FindWindowW(None, &HSTRING::from("Howl document fixture")) }.ok()
    });
    let (mut reader, _events, _executor) = NativeUi::for_window(form).expect("attach");
    let name = "Howl filled document";
    let filled = until("the document is in the tree", || {
        reader
            .snapshot()
            .elements
            .into_iter()
            .find(|element| element.name == name)
    })
    .reference;
    let before = reader
        .text_state(filled)
        .expect("a text control has a state");
    assert_eq!(
        reader.text_state(filled),
        Some(before),
        "reading changes nothing"
    );

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).expect("UIA");
        let condition = automation
            .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(BSTR::from(name)))
            .expect("condition");
        let document = automation
            .ElementFromHandle(form)
            .and_then(|root| root.FindFirst(TreeScope_Descendants, &condition))
            .expect("the document");
        document
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .and_then(|text| text.DocumentRange())
            .and_then(|range| range.Select())
            .expect("select all of the document");
    }
    assert_ne!(
        reader.text_state(filled),
        Some(before),
        "selecting all of the text is a change"
    );
}
