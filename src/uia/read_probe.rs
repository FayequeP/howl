//! Scratch measurement for ZIPL-411. Not for main.
#![allow(clippy::all)]
use super::*;
use crate::actions::gesture::{GestureExecutor, MenuSource};
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::AtomicUsize;
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;
use windows::core::{HSTRING, w};

pub struct Flag;
thread_local!(static FLAG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
impl Flag {
    pub fn store(&self, old: bool, _: Ordering) {
        FLAG.set(old);
    }
    pub fn load(&self, _: Ordering) -> bool {
        FLAG.get()
    }
}
pub static OLD: Flag = Flag;
static CALLS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn n<T>(value: &T) -> &T {
    CALLS.fetch_add(1, Ordering::Relaxed);
    value
}

fn say(line: String) {
    let _ = writeln!(std::io::stderr(), "PROBE {line}");
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const FORM: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl read probe'
$form.Width = 700
$form.Height = 600
$form.TopMost = $true
$menu = New-Object Windows.Forms.MainMenu
$file = $menu.MenuItems.Add('File')
1..12 | % { [void]$file.MenuItems.Add("File item $_") }
$form.Menu = $menu
$strip = New-Object Windows.Forms.ToolStripDropDownButton
$strip.Text = 'Strip'
1..12 | % { [void]$strip.DropDownItems.Add("Strip item $_") }
$bar = New-Object Windows.Forms.ToolStrip
[void]$bar.Items.Add($strip)
$form.Controls.Add($bar)
$y = 40
foreach ($count in 12, 200) {
  $box = New-Object Windows.Forms.ComboBox
  $box.DropDownStyle = 'DropDownList'
  $box.AccessibleName = "Combo $count"
  1..$count | % { [void]$box.Items.Add("Entry $_") }
  $box.Location = New-Object Drawing.Point(20, $y)
  $form.Controls.Add($box)
  if ($count -eq 12) { $small = $box }
  $y += 30
}
$plain = New-Object Windows.Forms.ListBox
$plain.AccessibleName = 'Plain list'
1..8 | % { [void]$plain.Items.Add("Row $_") }
$plain.Location = New-Object Drawing.Point(20, 300)
$plain.Size = New-Object Drawing.Size(150, 150)
$form.Controls.Add($plain)
$change = New-Object Windows.Forms.Button
$change.Text = 'Change'
$change.Location = New-Object Drawing.Point(20, $y)
$change.Add_Click({ $small.Items.RemoveAt(0); [void]$small.Items.Add('Added entry') })
$form.Controls.Add($change)
1..40 | % {
  $label = New-Object Windows.Forms.Label
  $label.Text = "Label $_"
  $label.Location = New-Object Drawing.Point((200 + 100 * ($_ % 4)), (40 + 20 * [Math]::Floor($_ / 4)))
  $label.Size = New-Object Drawing.Size(90, 18)
  $form.Controls.Add($label)
}
[Windows.Forms.Application]::Run($form)
"#;

const SAVE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$dir = Join-Path $env:TEMP 'howl-read-probe'
[void](New-Item -ItemType Directory -Force $dir)
1..300 | % { Set-Content (Join-Path $dir "note $_.txt") 'x' }
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl save owner'
$form.Add_Shown({
  $dialog = New-Object Windows.Forms.SaveFileDialog
  $dialog.InitialDirectory = $dir
  $dialog.Filter = 'Text|*.txt'
  [void]$dialog.ShowDialog($form)
})
[Windows.Forms.Application]::Run($form)
"#;

fn launch(script: &str) -> Kill {
    Kill(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", script])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn find(class: Option<windows::core::PCWSTR>, title: &str) -> HWND {
    let end = Instant::now() + Duration::from_secs(40);
    let title = HSTRING::from(title);
    loop {
        let found = match class {
            Some(class) => unsafe { FindWindowW(class, &title) },
            None => unsafe { FindWindowW(None, &title) },
        };
        if let Ok(window) = found
            && unsafe { IsWindowVisible(window) }.as_bool()
        {
            return window;
        }
        assert!(Instant::now() < end, "no window {title}");
        thread::sleep(Duration::from_millis(100));
    }
}

fn stats(mut times: Vec<f64>) -> String {
    times.sort_by(f64::total_cmp);
    format!(
        "median {:.2} ms [{:.2}-{:.2}] n={}",
        times[times.len() / 2],
        times[0],
        times[times.len() - 1],
        times.len()
    )
}

fn time<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let start = Instant::now();
    let value = f();
    (value, start.elapsed().as_secs_f64() * 1000.0)
}

fn one(label: &str, mut f: impl FnMut()) {
    f();
    say(format!(
        "{label}: {}",
        stats((0..15).map(|_| time(&mut f).1).collect())
    ));
}

type Seen = Vec<(String, Option<Vec<i32>>)>;

fn ids(items: &[(IUIAutomationElement, String)]) -> Seen {
    items
        .iter()
        .map(|(element, name)| (name.clone(), current_runtime_id(element)))
        .collect()
}

fn compare(
    label: &str,
    session: &Session,
    opener: Option<&IUIAutomationElement>,
    hidden: bool,
    rounds: usize,
) {
    let mut times = [Vec::new(), Vec::new()];
    let mut calls = [0, 0];
    let mut seen: [Option<Seen>; 2] = [None, None];
    for round in 0..rounds {
        for turn in 0..2 {
            let side = (round + turn) % 2;
            OLD.store(side == 0, Ordering::Relaxed);
            CALLS.store(0, Ordering::Relaxed);
            let (items, ms) = time(|| session.menu_items(opener, hidden));
            calls[side] = CALLS.load(Ordering::Relaxed);
            if round > 0 {
                times[side].push(ms);
            }
            let now = ids(&items);
            if let Some(before) = &seen[side] {
                if before != &now {
                    say(format!(
                        "{label}: side {side} is not steady: {} then {}",
                        before.len(),
                        now.len()
                    ));
                }
            }
            seen[side] = Some(now);
        }
    }
    OLD.store(false, Ordering::Relaxed);
    let [old, new] = seen;
    let (old, new) = (old.unwrap(), new.unwrap());
    let [told, tnew] = times;
    say(format!(
        "{label} hidden={hidden}: items {} vs {}, same={}, first={:?}; old {} requests {}; new {} requests {}",
        old.len(),
        new.len(),
        old == new,
        old.first(),
        calls[0],
        stats(told),
        calls[1],
        stats(tnew)
    ));
    if old != new {
        let extra: Vec<_> = old.iter().filter(|item| !new.contains(item)).collect();
        let missing: Vec<_> = new.iter().filter(|item| !old.contains(item)).collect();
        say(format!(
            "{label}: DIFFERENT, only old {extra:?}, only new {missing:?}"
        ));
    }
}

fn old_filename_edit(element: &IUIAutomationElement) -> bool {
    unsafe { n(element).CurrentControlType() }.ok() == Some(UIA_EditControlTypeId)
        && unsafe { n(element).CurrentAutomationId() }.is_ok_and(|id| id == "1001")
        && unsafe { n(element).CurrentName() }
            .is_ok_and(|name| crate::commands::same_name(&name.to_string(), "File name"))
}

fn new_filename_edit(element: &IUIAutomationElement) -> bool {
    if unsafe { element.CachedControlType() }.ok() == Some(UIA_EditControlTypeId) {
        CALLS.fetch_add(2, Ordering::Relaxed);
    }
    is_filename_edit(element)
}

fn folder(session: &Session, cached: bool) -> Option<String> {
    let mut folder = None;
    session.find_element(|element| {
        let kind = if cached {
            unsafe { element.CachedControlType() }
        } else {
            unsafe { n(element).CurrentControlType() }
        };
        if kind.ok() != Some(UIA_ToolBarControlTypeId) {
            return false;
        }
        folder = unsafe { n(element).CurrentName() }
            .ok()
            .and_then(|name| Some(name.to_string().strip_prefix("Address: ")?.to_owned()));
        folder.is_some()
    });
    folder
}

fn ab<T: PartialEq + std::fmt::Debug>(label: &str, old: impl Fn() -> T, new: impl Fn() -> T) {
    let mut times = [Vec::new(), Vec::new()];
    let mut calls = [0, 0];
    let mut out = [None, None];
    for round in 0..16 {
        for turn in 0..2 {
            let side = (round + turn) % 2;
            CALLS.store(0, Ordering::Relaxed);
            let (value, ms) = time(|| if side == 0 { old() } else { new() });
            calls[side] = CALLS.load(Ordering::Relaxed);
            if round > 0 {
                times[side].push(ms);
            }
            out[side] = Some(value);
        }
    }
    let [told, tnew] = times;
    say(format!(
        "{label}: same={} result={:?}; old {} requests {}; new {} requests {}",
        out[0] == out[1],
        out[0],
        calls[0],
        stats(told),
        calls[1],
        stats(tnew)
    ));
    assert_eq!(out[0], out[1]);
}

pub fn run() {
    let form = std::panic::catch_unwind(form).is_ok();
    let save = std::panic::catch_unwind(save).is_ok();
    assert!(form && save, "form {form}, save {save}");
}

fn form() {
    let _form = launch(FORM);
    let window = find(None, "Howl read probe");
    thread::sleep(Duration::from_secs(2));
    let (reader, _events, mut executor) = NativeUi::for_window(window).unwrap();
    let session = reader.shared.clone();
    let snapshot = session.snapshot();
    let element = |name: &str| {
        let snapshot = session.snapshot();
        let found = snapshot
            .elements
            .iter()
            .find(|element| element.name == name)
            .unwrap_or_else(|| panic!("{name}: {snapshot:?}"));
        (found.reference, session.element(found.reference).unwrap())
    };
    say(format!("form: {} elements", snapshot.elements.len()));
    one("form snapshot", || {
        session.snapshot();
    });
    one("form observe", || {
        session.observe();
    });
    let (_, change) = element("Change");
    let (_, combo) = element("Combo 12");
    one("CurrentName", || {
        let _ = unsafe { change.CurrentName() };
    });
    one("CurrentIsOffscreen", || {
        let _ = unsafe { change.CurrentIsOffscreen() };
    });
    one("CompareElements", || {
        let _ = unsafe { session.automation.CompareElements(&change, &combo) };
    });
    let menu = unsafe {
        session.automation.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_MenuControlTypeId.0),
        )
    }
    .unwrap();
    one("window-wide menu search", || {
        let _ = unsafe { session.root.FindAll(TreeScope_Descendants, &menu) };
    });
    let desktop = unsafe { session.automation.GetRootElement() }.unwrap();
    one("desktop popup search", || {
        let _ = unsafe { desktop.FindAll(TreeScope_Children, &menu) };
    });
    one("invoke_control_state (3 requests)", || {
        invoke_control_state(session.process_id().unwrap(), &change, || true);
    });
    one("bounds (2 requests)", || {
        let _ = unsafe { change.CurrentIsOffscreen() };
        let _ = unsafe { change.CurrentBoundingRectangle() };
    });
    one("password + value (3 requests)", || {
        let _ = crate::safety::windows::is_password_field(&combo);
        current_value(&combo);
    });

    for name in ["Plain list", "Combo 12", "Combo 200", "File"] {
        let (_, opener) = element(name);
        for hidden in [false, true] {
            compare(
                &format!("{name} closed"),
                &session,
                Some(&opener),
                hidden,
                11,
            );
        }
    }

    // Freshness: the app changes the list; each side must see it on its next read.
    let (_, combo) = element("Combo 12");
    unsafe {
        change
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .unwrap()
            .Invoke()
            .unwrap();
    }
    thread::sleep(Duration::from_millis(300));
    let drop_down = |element: &IUIAutomationElement, open: usize| unsafe {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{CB_SHOWDROPDOWN, SendMessageW};
        let handle = element.CurrentNativeWindowHandle().unwrap();
        SendMessageW(handle, CB_SHOWDROPDOWN, Some(WPARAM(open)), Some(LPARAM(0)));
        thread::sleep(Duration::from_millis(500));
    };
    drop_down(&combo, 1);
    compare("Combo 12 after change", &session, Some(&combo), true, 6);
    let names: Vec<_> = session
        .menu_items(Some(&combo), true)
        .into_iter()
        .map(|i| i.1)
        .collect();
    say(format!("after change: {names:?}"));
    drop_down(&combo, 0);
    assert_eq!(names.first().map(String::as_str), Some("Entry 2"));
    assert_eq!(names.last().map(String::as_str), Some("Added entry"));

    for name in ["Combo 12"] {
        let (_, combo) = element(name);
        drop_down(&combo, 1);
        compare(
            &format!("{name} dropped down"),
            &session,
            Some(&combo),
            true,
            6,
        );
        let items = session.menu_items(Some(&combo), true);
        let (_, ms) = time(|| {
            for (i, (a, _)) in items.iter().enumerate() {
                for (b, _) in &items[..i] {
                    let _ = unsafe { session.automation.CompareElements(a, b) };
                }
            }
        });
        say(format!(
            "{name}: comparing {} items pairwise {ms:.2} ms",
            items.len()
        ));
        let cache = unsafe { session.automation.CreateCacheRequest() }.unwrap();
        unsafe { cache.AddProperty(UIA_NamePropertyId) }.unwrap();
        unsafe { cache.AddProperty(UIA_IsOffscreenPropertyId) }.unwrap();
        let list_item = unsafe {
            session.automation.CreatePropertyCondition(
                UIA_ControlTypePropertyId,
                &VARIANT::from(UIA_ListItemControlTypeId.0),
            )
        }
        .unwrap();
        one(&format!("{name}: own items alone"), || {
            let _ = unsafe { combo.FindAllBuildCache(TreeScope_Descendants, &list_item, &cache) };
        });
        drop_down(&combo, 0);
    }

    for name in ["Combo 12"] {
        let (_, combo) = element(name);
        for open in [0, 1, 0] {
            drop_down(&combo, open);
            let (snapshot, ms) = time(|| session.snapshot());
            say(format!(
                "{name} open={open}: window snapshot {ms:.0} ms, {} elements, {:?}",
                snapshot.elements.len(),
                snapshot.quality
            ));
            let (_, ms) = time(|| session.observe());
            say(format!("{name} open={open}: window observe {ms:.0} ms"));
        }
    }
    // The whole gesture a user waits on: open the menu and list its items.
    executor.allow_foreground(true);
    for name in ["Plain list", "Combo 12", "Combo 200", "File"] {
        let mut times = [Vec::new(), Vec::new()];
        let mut counts = [Vec::new(), Vec::new()];
        let mut found = [Vec::new(), Vec::new()];
        let mut errors = [0, 0];
        for round in 0..8 {
            for turn in 0..2 {
                let side = (round + turn) % 2;
                thread::sleep(Duration::from_millis(1500));
                let (reference, opener) = element(name);
                OLD.store(side == 0, Ordering::Relaxed);
                CALLS.store(0, Ordering::Relaxed);
                let (opened, ms) =
                    time(|| executor.open_menu(MenuSource::Opener(reference), &|| false));
                let calls = CALLS.load(Ordering::Relaxed);
                match opened {
                    Ok(opened) => {
                        say(format!(
                            "round {round} old={} {name}: {} items, {ms:.0} ms, {calls} requests, {:?}",
                            side == 0,
                            opened.items.elements.len(),
                            opened.report
                        ));
                        if round > 0 {
                            times[side].push(ms);
                            counts[side].push(calls);
                        }
                        found[side] = opened
                            .items
                            .elements
                            .iter()
                            .map(|e| e.name.clone())
                            .collect();
                        if false {
                            compare(&format!("{name} open"), &session, Some(&opener), false, 3);
                        }
                    }
                    Err(error) => {
                        errors[side] += 1;
                        say(format!("{name} open_menu side {side}: {error:?}"));
                    }
                }
                executor.close_menu();
                thread::sleep(Duration::from_millis(250));
            }
        }
        OLD.store(false, Ordering::Relaxed);
        let [told, tnew] = times;
        if told.is_empty() || tnew.is_empty() {
            continue;
        }
        say(format!(
            "E2E open {name}: items {} vs {} same={} errors {errors:?}; old requests {:?} {}; new requests {:?} {}",
            found[0].len(),
            found[1].len(),
            found[0] == found[1],
            counts[0],
            stats(told),
            counts[1],
            stats(tnew)
        ));
    }
    drop((session, reader, executor, _events));
}

fn save() {
    let _save = launch(SAVE);
    let window = find(Some(w!("#32770")), "Save As");
    thread::sleep(Duration::from_secs(4));
    let (reader, _events, _executor) = NativeUi::for_window(window).unwrap();
    let session = &reader.shared;
    let snapshot = session.snapshot();
    say(format!(
        "save dialog: {} elements, {} edits, button {:?}",
        snapshot.elements.len(),
        snapshot
            .elements
            .iter()
            .filter(|e| e.role == Role::Edit)
            .count(),
        session.save_dialog_button().is_some()
    ));
    let id = |element: Option<IUIAutomationElement>| {
        element.map(|element| {
            (
                current_runtime_id(&element),
                unsafe { element.CurrentName() }.map(|n| n.to_string()).ok(),
            )
        })
    };
    ab(
        "Save As file-name search",
        || id(session.find_element(old_filename_edit)),
        || id(session.find_element(new_filename_edit)),
    );
    ab(
        "Save As folder search (not in this change)",
        || folder(session, false),
        || folder(session, true),
    );
    one("save dialog snapshot", || {
        session.snapshot();
    });
}
