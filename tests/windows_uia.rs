#![cfg(windows)]

use howlpc::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Route},
    },
    app::driver::window::{dialogs_of, opened_dialog},
    safety::{contract::Impact, typing_impact},
    uia::{
        NativeUi, NativeUiEvents,
        contract::{ElementRef, Role, Toggled, TreeQuality, UiEvents, UiReader},
    },
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, IsWindowVisible, SW_HIDE, ShowWindow,
            WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        },
    },
    core::w,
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
        Err(ActionError::Refused)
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
$empty = New-Object Windows.Forms.RichTextBox
$empty.AccessibleName = 'Howl empty document'
$empty.Dock = 'Top'
$filled = New-Object Windows.Forms.RichTextBox
$filled.AccessibleName = 'Howl filled document'
$filled.Text = 'Notes to keep'
$filled.Dock = 'Bottom'
$form.Controls.Add($empty)
$form.Controls.Add($filled)
$form.Add_Shown({ $form.Text = 'Howl document fixture' })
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

fn click(scope: &mut howlpc::app::driver::window::WindowScope, name: &str) {
    use howlpc::core::contract::Scope;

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

const TWO_DOCUMENTS_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$note = New-Object Windows.Forms.Form
$note.Text = 'Howl first document'
$other = New-Object Windows.Forms.Form
$other.Text = 'Howl second document'
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 1
$timer.Add_Tick({
    $timer.Stop()
    [void](New-Object Windows.Forms.SaveFileDialog).ShowDialog($script:asks)
})
$there = New-Object Windows.Forms.Button
$there.Text = 'Save the second'
$there.Dock = 'Top'
$there.Add_Click({ $script:asks = $other; $timer.Start() })
$here = New-Object Windows.Forms.Button
$here.Text = 'Save the first'
$here.Dock = 'Top'
$here.Add_Click({ $script:asks = $note; $timer.Start() })
$note.Controls.Add($there)
$note.Controls.Add($here)
$other.Show()
[Windows.Forms.Application]::Run($note)
"#;

/// A Save As that another document of the same app opens is not where the click led, and
/// Howl stays in the document it was asked about. That document's own Save As is.
#[test]
fn the_scope_does_not_move_to_another_documents_dialog() {
    use howlpc::{app::driver::window::WindowScope, core::contract::Scope};
    use windows::{
        Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{
                FindWindowW, GW_OWNER, GetWindow, IsWindow, PostMessageW, WM_CLOSE,
            },
        },
        core::HSTRING,
    };

    let _session = one_session();
    let _window = launch(TWO_DOCUMENTS_FIXTURE);
    let document = |title: &str| {
        until("the fixture's documents open", || {
            unsafe { FindWindowW(None, &HSTRING::from(title)) }.ok()
        })
    };
    let note = document("Howl first document");
    let other = document("Howl second document");
    let save_as_of = |owner: HWND| {
        until("Save As opens", || {
            let dialog = unsafe { FindWindowW(w!("#32770"), w!("Save As")) }.ok()?;
            let its_own = unsafe { GetWindow(dialog, GW_OWNER) }.ok() == Some(owner);
            (its_own && unsafe { IsWindowVisible(dialog) }.as_bool()).then_some(dialog)
        })
    };
    let mut scope = WindowScope::attach(note, "Howl first document".into()).expect("attach");

    click(&mut scope, "Save the second");
    let theirs = save_as_of(other);
    assert_eq!(scope.follow_dialog(), None);
    assert_eq!(scope.window(), note);
    unsafe { PostMessageW(Some(theirs), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
    until("the second document's Save As closes", || {
        (!unsafe { IsWindow(Some(theirs)) }.as_bool()).then_some(())
    });

    click(&mut scope, "Save the first");
    let ours = save_as_of(note);
    assert_eq!(scope.follow_dialog().as_deref(), Some("Save As"));
    assert_eq!(scope.window(), ours);
}

/// A window of the standard dialog class, opened by this test.
struct Shown(HWND);

impl Shown {
    fn new(owner: Option<&Shown>) -> Self {
        let window = unsafe {
            CreateWindowExW(
                Default::default(),
                w!("#32770"),
                w!("Howl owner test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                40,
                40,
                300,
                200,
                owner.map(|owner| owner.0),
                None,
                None,
                None,
            )
        };
        Self(window.expect("create a window in this process"))
    }

    fn hide(&self) {
        let _ = unsafe { ShowWindow(self.0, SW_HIDE) };
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

/// The dialog an action in `window` is taken to have opened, when `act` is all it did.
fn opened_by<T>(window: &Shown, act: impl FnOnce() -> T) -> (Option<HWND>, T) {
    let before = dialogs_of(window.0);
    let done = act();
    let opened = opened_dialog(window.0, &before, Duration::ZERO);
    (opened.map(|(dialog, _)| dialog), done)
}

#[test]
fn a_new_dialog_of_another_document_is_not_this_windows() {
    let _session = one_session();
    let hidden = Shown::new(None);
    hidden.hide();
    let frame = Shown::new(None);
    let (note, other) = (Shown::new(None), Shown::new(None));
    let (tool, other_tool) = (Shown::new(Some(&frame)), Shown::new(Some(&frame)));
    let (prompt, other_prompt) = (Shown::new(Some(&note)), Shown::new(Some(&other)));
    for (what, window, owner, its_own) in [
        ("its own", &note, Some(&note), true),
        ("one its own dialog opened", &note, Some(&prompt), true),
        ("nobody's", &note, None, true),
        ("one of the app's hidden window", &note, Some(&hidden), true),
        ("another document's", &note, Some(&other), false),
        (
            "one another's dialog opened",
            &note,
            Some(&other_prompt),
            false,
        ),
        ("from a dialog, its document's", &prompt, Some(&note), true),
        ("from a dialog, another's", &prompt, Some(&other), false),
        ("their shared frame's", &tool, Some(&frame), true),
        ("another's in the frame", &tool, Some(&other_tool), false),
    ] {
        let (opened, dialog) = opened_by(window, || Shown::new(owner));
        assert_eq!(opened, its_own.then_some(dialog.0), "{what}");
    }
}

/// Hiding a document leaves the dialogs it owns showing. One that was open before the
/// action is not new because of that; one that opens afterwards is.
#[test]
fn hiding_another_document_does_not_make_its_open_dialog_new() {
    let _session = one_session();
    let (note, other) = (Shown::new(None), Shown::new(None));
    let old = Shown::new(Some(&other));

    let (opened, ()) = opened_by(&note, || other.hide());
    assert!(!unsafe { IsWindowVisible(other.0) }.as_bool());
    assert!(unsafe { IsWindowVisible(old.0) }.as_bool());
    assert_eq!(opened, None);

    let (opened, new) = opened_by(&note, || Shown::new(Some(&other)));
    assert_eq!(opened, Some(new.0));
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

/// Check boxes that answer a toggle in different ways. Each change of a box is written
/// to a file by the box's own event, so a test can compare what Howl confirmed with what
/// the app holds.
const CHECK_BOX_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
function Note($box) { [IO.File]::AppendAllText($env:HOWL_BOXES, "$($box.Text)=$($box.CheckState)`n") }
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl check box fixture'
$form.Height = 400
$rows = New-Object Windows.Forms.FlowLayoutPanel
$rows.Dock = 'Fill'
$rows.FlowDirection = 'TopDown'
$boxes = @{}
foreach ($name in 'Plain', 'Three', 'Late', 'Ignored', 'Reverted', 'Other', 'Gone') {
    $box = New-Object Windows.Forms.CheckBox
    $box.Text = $name
    $box.AutoCheck = $name -in 'Plain', 'Three', 'Gone'
    $box.ThreeState = $name -eq 'Three'
    $box.Add_CheckStateChanged({ Note $this })
    $boxes[$name] = $box
    $rows.Controls.Add($box)
    Note $box
}
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 400
$timer.Add_Tick({ $timer.Stop(); $boxes.Late.Checked = -not $boxes.Late.Checked })
$boxes.Late.Add_Click({ $timer.Start() })
$boxes.Reverted.Add_Click({ $this.Checked = $true; $this.Checked = $false })
$boxes.Other.Add_Click({ $boxes.Plain.Checked = -not $boxes.Plain.Checked })
$boxes.Gone.Add_Click({ $this.Dispose() })
$form.Controls.Add($rows)
[Windows.Forms.Application]::Run($form)
"#;

const WPF_CHECK_BOX_FIXTURE: &str = r#"
Add-Type -AssemblyName PresentationFramework
function Note($box) { [IO.File]::AppendAllText($env:HOWL_BOXES, "$($box.Content)=$($box.IsChecked)`n") }
$window = New-Object Windows.Window
$window.Title = 'Howl WPF check box fixture'
$window.Width = 300
$window.Height = 200
$rows = New-Object Windows.Controls.StackPanel
foreach ($name in 'Plain', 'Reverted') {
    $box = New-Object Windows.Controls.CheckBox
    $box.Content = $name
    $box.Add_Checked({ Note $this })
    $box.Add_Unchecked({ Note $this })
    if ($name -eq 'Reverted') { $box.Add_Checked({ $this.IsChecked = $false }) }
    [void]$rows.Children.Add($box)
    Note $box
}
Add-Type -ReferencedAssemblies PresentationFramework, PresentationCore, WindowsBase, System.Xaml, UIAutomationTypes, UIAutomationProvider @'
using System.Windows.Automation.Peers;
using System.Windows.Controls;
public class Stateless : Label {
    protected override AutomationPeer OnCreateAutomationPeer() { return new Peer(this); }
    class Peer : FrameworkElementAutomationPeer {
        public Peer(Stateless owner) : base(owner) { }
        protected override AutomationControlType GetAutomationControlTypeCore() { return AutomationControlType.CheckBox; }
    }
}
'@
$stateless = New-Object Stateless
$stateless.Content = 'Stateless'
[Windows.Automation.AutomationProperties]::SetName($stateless, 'Stateless')
[void]$rows.Children.Add($stateless)
$window.Content = $rows
[void]$window.ShowDialog()
"#;

struct CheckBoxes {
    reader: NativeUi,
    events: NativeUiEvents,
    executor: NativeExecutor,
    states: PathBuf,
    _window: TestWindow,
}

impl CheckBoxes {
    fn open(fixture: &str, states: &str) -> Self {
        let states = std::env::temp_dir().join(format!("howl-{states}-{}", std::process::id()));
        let _ = fs::remove_file(&states);
        let window = TestWindow(
            Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", fixture])
                .env("HOWL_BOXES", &states)
                .stdout(Stdio::null())
                .spawn()
                .expect("launch the check box fixture"),
        );
        let (mut reader, events, executor) = until("the check box fixture opens", || {
            NativeUi::for_process(window.0.id()).ok()
        });
        until("its check boxes are in the tree", || {
            reader
                .snapshot()
                .elements
                .iter()
                .any(|element| element.role == Role::Checkbox)
                .then_some(())
        });
        Self {
            reader,
            events,
            executor,
            states,
            _window: window,
        }
    }

    /// Every state the app gave the box, the first before any action.
    fn states(&self, name: &str) -> Vec<String> {
        fs::read_to_string(&self.states)
            .expect("the fixture writes its states")
            .lines()
            .filter_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(str::to_owned)
            .collect()
    }

    fn find(&mut self, name: &str) -> ElementRef {
        self.reader
            .snapshot()
            .elements
            .into_iter()
            .find(|element| element.role == Role::Checkbox && element.name == name)
            .unwrap_or_else(|| panic!("{name} is in the tree"))
            .reference
    }

    /// What Howl reads the box as.
    fn reads(&mut self, name: &str) -> Option<Toggled> {
        let target = self.find(name);
        self.reader.toggled(target)
    }

    fn toggle(&mut self, name: &str) -> Verification {
        let target = self.find(name);
        self.events.discard_pending();
        let receipt = self
            .executor
            .execute(
                &Action {
                    target,
                    operation: Operation::Toggle,
                },
                Route::BackgroundOnly,
            )
            .unwrap_or_else(|error| panic!("toggle {name}: {error:?}"));
        EventVerifier.verify(receipt, &mut self.events, Duration::from_millis(1_500))
    }
}

impl Drop for CheckBoxes {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.states);
    }
}

/// Windows Forms raises no UI Automation event when a check box changes.
#[test]
fn a_check_box_that_changed_is_confirmed_in_each_state() {
    let _session = one_session();
    let mut boxes = CheckBoxes::open(CHECK_BOX_FIXTURE, "changed");
    for (name, states) in [
        ("Plain", &["Unchecked", "Checked", "Unchecked"][..]),
        (
            "Three",
            &["Unchecked", "Checked", "Indeterminate", "Unchecked"],
        ),
        ("Late", &["Unchecked", "Checked", "Unchecked"]),
    ] {
        for so_far in 2..=states.len() {
            assert_eq!(boxes.toggle(name), Verification::Verified, "{name}");
            assert_eq!(boxes.states(name), states[..so_far], "{name}");
        }
    }
}

#[test]
fn a_check_box_reads_as_the_state_its_app_holds() {
    let _session = one_session();
    let mut boxes = CheckBoxes::open(CHECK_BOX_FIXTURE, "read");
    for state in [
        Toggled::Off,
        Toggled::On,
        Toggled::Indeterminate,
        Toggled::Off,
    ] {
        let held = match boxes.states("Three").last().map(String::as_str) {
            Some("Unchecked") => Toggled::Off,
            Some("Checked") => Toggled::On,
            Some("Indeterminate") => Toggled::Indeterminate,
            other => panic!("{other:?}"),
        };
        assert_eq!(held, state);
        assert_eq!(boxes.reads("Three"), Some(state));
        boxes.toggle("Three");
    }
    let old = boxes.find("Plain");
    assert_eq!(boxes.reader.toggled(old), Some(Toggled::Off));
    boxes.reader.snapshot();
    assert_eq!(boxes.reader.toggled(old), None, "an older read's reference");
    let gone = boxes.find("Gone");
    boxes.toggle("Gone");
    assert_eq!(boxes.reader.toggled(gone), None, "a box that is gone");
}

#[test]
fn a_check_box_that_gives_no_state_reads_as_none() {
    let _session = one_session();
    let mut boxes = CheckBoxes::open(WPF_CHECK_BOX_FIXTURE, "stateless");
    assert_eq!(boxes.reads("Plain"), Some(Toggled::Off));
    assert_eq!(boxes.reads("Stateless"), None);
}

#[test]
fn a_check_box_not_seen_to_change_is_not_confirmed() {
    let _session = one_session();
    let mut boxes = CheckBoxes::open(CHECK_BOX_FIXTURE, "unchanged");
    for (name, states) in [
        ("Ignored", &["Unchecked"][..]),
        ("Reverted", &["Unchecked", "Checked", "Unchecked"]),
        ("Other", &["Unchecked"]),
        ("Gone", &["Unchecked", "Checked"]),
    ] {
        assert_eq!(boxes.toggle(name), Verification::Unknown, "{name}");
        assert_eq!(boxes.states(name), states, "{name}");
    }
    assert_eq!(
        boxes.states("Plain"),
        ["Unchecked", "Checked"],
        "toggling Other changed this box instead"
    );
}

/// WPF does raise an event for each change, also for one its app takes back at once.
#[test]
fn a_change_the_app_took_back_is_not_confirmed_by_its_event() {
    let _session = one_session();
    let mut boxes = CheckBoxes::open(WPF_CHECK_BOX_FIXTURE, "wpf");
    assert_eq!(boxes.toggle("Plain"), Verification::Verified);
    assert_eq!(boxes.states("Plain"), ["False", "True"]);
    let seen = boxes.toggle("Reverted");
    assert_eq!(boxes.states("Reverted"), ["False", "True", "False"]);
    assert_eq!(seen, Verification::Unknown);
}
