use crate::{
    planner::Handler,
    shell::{self, ConfirmationDetail, PendingClarification, Presenter, StepResult},
    target_filter,
};
use howlpc::{
    app::{cli::DEFAULT_TIMEOUT_MS, driver::window::WindowScope},
    core::contract::StepOutcome,
    uia::contract::UiReader,
};
use std::{mem, thread, time::Duration};
use windows::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    UI::WindowsAndMessaging::{
        GA_ROOT, GW_HWNDNEXT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetForegroundWindow,
        GetTopWindow, GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
        IsIconic, IsWindow, IsWindowVisible,
    },
};

/// How long the tray waits for evidence that an action worked: the product default,
/// so a slow PC is not told a working action went unconfirmed.
const LIVE_TIMEOUT: Duration = Duration::from_millis(DEFAULT_TIMEOUT_MS);
const CHROME_LAZY_UIA_RETRY: Duration = Duration::from_millis(150);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetWindow {
    pub hwnd: isize,
    pub title: String,
}

impl TargetWindow {
    pub fn is_alive(&self) -> bool {
        let hwnd = HWND(self.hwnd as *mut _);
        unsafe {
            IsWindow(Some(hwnd)).as_bool()
                && IsWindowVisible(hwnd).as_bool()
                && !IsIconic(hwnd).as_bool()
                && window_cloaked(hwnd) == 0
        }
    }

    pub fn refreshed_title(&self) -> String {
        window_title(HWND(self.hwnd as *mut _)).unwrap_or_else(|| self.title.clone())
    }
}

/// Find the live desktop app window to target: prefer the current foreground window
/// when it is not Howl, DWM-cloaked, or a Windows shell/input host; otherwise pick
/// the topmost visible non-minimized app window in Z-order.
pub fn find_target_window(ignore_pid: u32) -> Option<TargetWindow> {
    let foreground = unsafe { GetForegroundWindow() };
    if let Some(target) = usable_target(foreground, ignore_pid, false) {
        return Some(target);
    }
    let mut candidate = unsafe { GetTopWindow(None) };
    while let Ok(window) = candidate {
        if let Some(target) = usable_target(window, ignore_pid, true) {
            return Some(target);
        }
        candidate = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    None
}

fn usable_target(hwnd: HWND, ignore_pid: u32, require_title: bool) -> Option<TargetWindow> {
    if hwnd.is_invalid() {
        return None;
    }
    let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
    if root.is_invalid() || root != hwnd {
        return None;
    }
    if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { IsIconic(hwnd).as_bool() } {
        return None;
    }
    let mut owner_pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut owner_pid)) };
    if owner_pid == 0 || owner_pid == ignore_pid {
        return None;
    }
    let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
    let cloaked = window_cloaked(hwnd);
    let class = window_class(hwnd);
    let title = window_title(hwnd);
    let title = target_filter::resolve_target_title(
        &class,
        title.as_deref(),
        ex_style,
        cloaked,
        require_title,
    )?;
    Some(TargetWindow {
        hwnd: hwnd.0 as isize,
        title,
    })
}

fn window_cloaked(hwnd: HWND) -> u32 {
    let mut cloaked = 0u32;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            mem::size_of::<u32>() as u32,
        )
    }
    .is_ok();
    if ok { cloaked } else { 0 }
}

fn window_title(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    if len <= 0 {
        return None;
    }
    let title = String::from_utf16_lossy(&buffer[..len as usize])
        .trim()
        .to_string();
    (!title.is_empty()).then_some(title)
}

fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Execute `command` against a live top-level Windows window via UI Automation.
/// Must be called on a non-UI worker thread (initializes COM as MTA). Returns the window
/// the instruction ended in: a dialog an action opened, or `target` itself.
pub fn run_on_window(
    target: &TargetWindow,
    command: &str,
    spoken: bool,
    pending: Option<&PendingClarification>,
    presenter: &mut dyn Presenter,
) -> (TargetWindow, StepResult) {
    let Ok(mut scope) = WindowScope::attach(HWND(target.hwnd as *mut _), target.title.clone())
    else {
        return (target.clone(), unreachable_window(target));
    };

    let result = crate::planner::run_in_grammar(
        &mut scope,
        presenter,
        command,
        spoken,
        pending,
        LIVE_TIMEOUT,
        &mut wait_for_tree,
    );
    (scope_window(&scope), result)
}

/// The names of the controls in `target`; none when it cannot be read.
pub fn control_names(target: &TargetWindow) -> Vec<String> {
    WindowScope::attach(HWND(target.hwnd as *mut _), target.title.clone())
        .map(|mut scope| {
            scope
                .snapshot()
                .elements
                .into_iter()
                .map(|element| element.name)
                .collect()
        })
        .unwrap_or_default()
}

/// Who runs a new instruction in `target` (see [`crate::planner::route`]).
pub fn route(target: &TargetWindow, text: &str, pending: Option<&PendingClarification>) -> Handler {
    WindowScope::attach(HWND(target.hwnd as *mut _), target.title.clone()).map_or_else(
        |_| crate::planner::route_unreached(text, pending),
        |mut scope| crate::planner::route(&mut scope, text, pending, &mut wait_for_tree),
    )
}

/// Browsers like Chrome lazily enable their web accessibility tree on the first UIA
/// query, so a tree that cannot be read yet is read again after this.
fn wait_for_tree() {
    thread::sleep(CHROME_LAZY_UIA_RETRY);
}

/// Execute a single previously confirmed sensitive action against `target`, then
/// continue any remaining clauses without carrying approval forward.
pub fn run_approved(
    target: &TargetWindow,
    confirmed: &ConfirmationDetail,
    presenter: &mut dyn Presenter,
) -> (TargetWindow, StepResult) {
    let Ok(mut scope) = WindowScope::attach(HWND(target.hwnd as *mut _), target.title.clone())
    else {
        return (target.clone(), unreachable_window(target));
    };
    let result =
        shell::execute_approved_in_window(&mut scope, presenter, confirmed, None, LIVE_TIMEOUT);
    (scope_window(&scope), result)
}

fn scope_window(scope: &WindowScope) -> TargetWindow {
    TargetWindow {
        hwnd: scope.window().0 as isize,
        title: scope.window_title().to_string(),
    }
}

fn unreachable_window(target: &TargetWindow) -> StepResult {
    StepResult {
        outcome: StepOutcome::Unmatched,
        message: format!("Could not connect to \"{}\".", target.title),
        clarification: None,
        confirmation: None,
        executed_any: false,
        skipped_any: false,
        bounds: None,
        dialog: None,
        tour: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{activity_log::Typed, shell::Preview};
    use howlpc::{
        core::contract::{Planned, Proceed},
        safety::contract::Impact,
        uia::contract::Bounds,
        verification::contract::Verification,
    };
    use std::{
        process::{Child, Command, Stdio},
        time::Instant,
    };
    use windows::Win32::{Foundation::RECT, UI::WindowsAndMessaging::GetWindowRect};

    #[test]
    fn a_change_seen_after_a_second_on_a_slow_pc_still_counts_as_verified() {
        use howlpc::{
            actions::contract::Receipt,
            uia::contract::{ChangeKind, ElementRef, UiEvent, UiEvents},
            verification::{EventVerifier, contract::Verifier},
        };
        struct Slow(UiEvent, Duration);
        impl UiEvents for Slow {
            fn discard_pending(&mut self) {}
            fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
                thread::sleep(self.1.min(timeout));
                (self.1 <= timeout).then_some(self.0)
            }
        }
        let expected = UiEvent {
            source: ElementRef { snapshot: 1, id: 1 },
            kind: ChangeKind::Invoked,
        };
        let receipt = || Receipt { expected };
        let slow = Duration::from_millis(1_200);
        assert_eq!(
            EventVerifier.verify(receipt(), &mut Slow(expected, slow), LIVE_TIMEOUT),
            Verification::Verified
        );
        assert_eq!(
            EventVerifier.verify(
                receipt(),
                &mut Slow(expected, LIVE_TIMEOUT + slow),
                LIVE_TIMEOUT
            ),
            Verification::Unknown
        );
    }

    /// A real window in its own process. Its title reports what the form holds and
    /// how often each button was really clicked, plus where the text box is on screen.
    /// Export only changes a line of text inside the window, and Refresh changes nothing
    /// a user could see.
    const FORM: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.StartPosition = 'Manual'
$form.SetBounds(80, 80, 420, 280)
$edit = New-Object Windows.Forms.TextBox
$edit.AccessibleName = 'File name'
$edit.SetBounds(16, 24, 260, 24)
$clicks = @{ saved = 0; deleted = 0; admin = 0; cleaned = 0 }
$report = {
    $r = $form.RectangleToScreen($edit.Bounds)
    $form.Text = "Howl tray fixture name=[$($edit.Text)] saved=$($clicks.saved) deleted=$($clicks.deleted) admin=$($clicks.admin) cleaned=$($clicks.cleaned) edit=$($r.Left),$($r.Top),$($r.Right),$($r.Bottom)"
}
$edit.Add_TextChanged($report)
$form.Controls.Add($edit)
$top = 64
foreach ($button in @(@('Save', 'saved'), @('Delete draft', 'deleted'), @('Run as administrator', 'admin'), @('Refresh', ''))) {
    $control = New-Object Windows.Forms.Button
    $control.Text = $button[0]
    $control.Tag = $button[1]
    $control.SetBounds(16, $top, 200, 30)
    $control.Add_Click({ if ($this.Tag) { $clicks[$this.Tag]++; & $report } })
    $form.Controls.Add($control)
    $top += 40
}
$status = New-Object Windows.Forms.Label
$status.Text = 'Not exported yet'
$status.AccessibleName = 'Export status'
$status.SetBounds(230, 68, 170, 24)
$form.Controls.Add($status)
$export = New-Object Windows.Forms.Button
$export.Text = 'Export'
$export.SetBounds(230, 104, 160, 30)
$export.Add_Click({ $status.Text = 'Exported' })
$form.Controls.Add($export)
$clean = New-Object Windows.Forms.Button
$clean.Text = 'Clean up'
$clean.SetBounds(230, 144, 160, 30)
$clean.Add_Click({
    $form.BeginInvoke([Action]{
        $answer = [Windows.Forms.MessageBox]::Show($form, 'These 3 files will be permanently deleted.', 'Clean up', 'OKCancel')
        if ($answer -eq 'OK') { $clicks.cleaned++ }
        & $report
    }) | Out-Null
})
$form.Controls.Add($clean)
$form.Add_Shown($report)
[Windows.Forms.Application]::Run($form)
"#;

    struct Form {
        process: Child,
        target: TargetWindow,
        _alone: std::sync::MutexGuard<'static, ()>,
    }

    /// One live fixture at a time: a UI Automation call that waits on one window's
    /// busy app can hold up the test process's calls to another.
    static LIVE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl Drop for Form {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    impl Form {
        fn open() -> Self {
            let alone = LIVE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let process = Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", FORM])
                .stdout(Stdio::null())
                .spawn()
                .expect("launch the Windows Forms fixture");
            let mut form = Self {
                target: TargetWindow {
                    hwnd: 0,
                    title: String::new(),
                },
                process,
                _alone: alone,
            };
            let deadline = Instant::now() + Duration::from_secs(30);
            while form.target.hwnd == 0 {
                assert!(Instant::now() < deadline, "the fixture window did not open");
                thread::sleep(Duration::from_millis(100));
                let mut candidate = unsafe { GetTopWindow(None) };
                while let Ok(window) = candidate {
                    let mut pid = 0;
                    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
                    if pid == form.process.id()
                        && let Some(title) = window_title(window)
                        && title.contains("edit=")
                    {
                        form.target = TargetWindow {
                            hwnd: window.0 as isize,
                            title,
                        };
                        break;
                    }
                    candidate = unsafe { GetWindow(window, GW_HWNDNEXT) };
                }
            }
            form
        }

        fn title(&self) -> String {
            self.target.refreshed_title()
        }

        /// The value after `key=`, up to the next space or the closing bracket.
        fn field(&self, key: &str) -> String {
            let title = self.title();
            let rest = title
                .split_once(&format!("{key}="))
                .unwrap_or_else(|| panic!("no {key} in {title:?}"))
                .1;
            match rest.strip_prefix('[') {
                Some(text) => text.split_once(']').unwrap().0.to_string(),
                None => rest.split(' ').next().unwrap().to_string(),
            }
        }

        fn wait_for(&self, key: &str, value: &str) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.field(key) != value {
                assert!(
                    Instant::now() < deadline,
                    "{key} never became {value:?}: {:?}",
                    self.title()
                );
                thread::sleep(Duration::from_millis(20));
            }
        }

        fn window_bounds(&self) -> Bounds {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(HWND(self.target.hwnd as *mut _), &mut rect) }.unwrap();
            Bounds {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
            }
        }
    }

    /// Stands in for the tray overlay: notes what was shown, and what the form looked
    /// like at that moment, and plays the stop key when asked to.
    struct Watcher<'a> {
        form: &'a Form,
        shown: Vec<(Preview, String)>,
        stop: bool,
    }

    impl Presenter for Watcher<'_> {
        fn waits(&self) -> u64 {
            0
        }
        fn needs_screen(
            &mut self,
            _planned: &Planned<'_>,
            _window: Option<&str>,
            _typed: &Typed,
        ) -> Proceed {
            Proceed::Act
        }

        fn stopped(&self) -> bool {
            false
        }

        fn paused(&self) -> bool {
            false
        }

        fn about_to_act(&mut self, preview: &Preview) -> Proceed {
            self.shown.push((preview.clone(), self.form.title()));
            (!self.stop).into()
        }
    }

    fn inside(inner: Bounds, outer: Bounds) -> bool {
        inner.left >= outer.left
            && inner.top >= outer.top
            && inner.right <= outer.right
            && inner.bottom <= outer.bottom
            && inner.left < inner.right
            && inner.top < inner.bottom
    }

    #[test]
    fn a_chain_the_grammar_cannot_finish_goes_to_the_planner_before_anything_runs() {
        let form = Form::open();
        assert_eq!(
            route(
                &form.target,
                "type quarterly report into File name, then click Archive",
                None,
            ),
            Handler::Planner
        );
        assert_eq!(
            route(
                &form.target,
                "type quarterly report into File name, then click Save",
                None,
            ),
            Handler::Grammar
        );
        assert_eq!(route(&form.target, "click Archive", None), Handler::Grammar);
        assert_eq!(form.field("name"), "", "deciding ran nothing");
        assert_eq!(form.field("saved"), "0");
    }

    /// The tray's real chain for a command: `HoldMisses` (inside `run_in_grammar`),
    /// `Recorder`, `GuardedPresenter`, and the loop's `TrayOperator` and
    /// `tray_settings`. The WinForms target commits on focus loss, so the screen is
    /// taken - and the pill must show before it is.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn tray_command_through_the_live_presenter_shows_the_pill_before_the_foreground_route() {
        use crate::{
            activity_log::ActivityLog,
            safety_controls::{GuardedPresenter, NEEDS_SCREEN, TaskControls},
            skills::Recorder,
        };
        use howlpc::{skills::session::Journal, verification::contract::Verification};
        use std::cell::Cell;

        let form = Form::open();
        let controls = TaskControls::new(ActivityLog::new(None));
        let pills = Cell::new(0);
        // The form's own title reports the edit's text, so what it held when the pill
        // showed says whether the action had run yet.
        let text_at_pill = Cell::new(None::<String>);
        let show = |preview: Preview| {
            if preview.text == NEEDS_SCREEN {
                pills.set(pills.get() + 1);
                text_at_pill.set(Some(form.field("name")));
            }
        };
        let never = || false;
        let mut guarded = GuardedPresenter {
            show: &show,
            stopped: &never,
            controls: &controls,
            dwell: Duration::from_millis(10),
            poll: Duration::from_millis(5),
            preview: None,
        };
        let mut journal = Journal::default();
        let mut recorder = Recorder::new(&mut guarded, &mut journal);
        let (_, result) = run_on_window(
            &form.target,
            "type quarterly report into File name",
            false,
            None,
            &mut recorder,
        );
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            result.message
        );
        form.wait_for("name", "quarterly report");
        assert_eq!(pills.get(), 1, "the screen notice was shown once");
        assert_eq!(
            text_at_pill.take().as_deref(),
            Some(""),
            "the pill showed before the screen route typed anything"
        );
    }

    #[test]
    fn the_tray_outlines_then_runs_routine_actions_and_asks_only_for_sensitive_ones() {
        let form = Form::open();
        let before = form.title();
        let mut watcher = Watcher {
            form: &form,
            shown: Vec::new(),
            stop: false,
        };

        // Typing is routine: outlined on the text box first, then run with no question.
        let typed = run_on_window(
            &form.target,
            "type quarterly report into File name",
            false,
            None,
            &mut watcher,
        )
        .1;
        assert_eq!(
            typed.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            typed.message
        );
        assert_eq!(typed.message, "Done: updated \"File name\".");
        assert_eq!(typed.confirmation, None);
        form.wait_for("name", "quarterly report");
        let (preview, title_when_shown) = watcher.shown.pop().expect("a preview before typing");
        assert!(watcher.shown.is_empty());
        assert_eq!(
            preview.text,
            "Typing \"quarterly report\" into \"File name\""
        );
        assert!(!preview.approved);
        assert_eq!(
            title_when_shown, before,
            "the outline came after the action"
        );
        let edit: Vec<i32> = form
            .field("edit")
            .split(',')
            .map(|part| part.parse().unwrap())
            .collect();
        assert_eq!(
            preview.bounds,
            Some(Bounds {
                left: edit[0],
                top: edit[1],
                right: edit[2],
                bottom: edit[3],
            })
        );
        assert_eq!(typed.bounds, preview.bounds);

        // Clicking a plain button is routine too, and Done because the window changed.
        let clicked = run_on_window(&form.target, "click Save", false, None, &mut watcher).1;
        assert_eq!(
            clicked.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            clicked.message
        );
        assert_eq!(clicked.message, "Done: clicked \"Save\".");
        assert_eq!(clicked.confirmation, None);
        form.wait_for("saved", "1");
        let (preview, title_when_shown) = watcher.shown.pop().expect("a preview before clicking");
        assert_eq!(preview.text, "Clicking \"Save\"");
        assert!(title_when_shown.contains("saved=0"), "{title_when_shown}");
        let save = preview.bounds.expect("the Save button is on screen");
        assert!(inside(save, form.window_bounds()), "{save:?}");
        assert!(
            save.top >= edit[3],
            "Save sits below the text box: {save:?}"
        );

        // A click that changes nothing is reported as sent, never as done.
        let unconfirmed = run_on_window(&form.target, "click Refresh", false, None, &mut watcher).1;
        assert_eq!(
            unconfirmed.outcome,
            StepOutcome::Completed(Verification::Unknown)
        );
        assert_eq!(
            unconfirmed.message,
            "Sent to \"Refresh\", but no change was confirmed."
        );

        // A click whose only effect is new text elsewhere in the window is Done too.
        let exported = run_on_window(&form.target, "click Export", false, None, &mut watcher).1;
        assert_eq!(
            exported.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            exported.message
        );
        assert_eq!(exported.message, "Done: clicked \"Export\".");

        // The stop key while the outline is up: the click never happens.
        watcher.stop = true;
        let stopped = run_on_window(&form.target, "click Save", false, None, &mut watcher).1;
        assert_eq!(stopped.outcome, StepOutcome::Stopped);
        assert_eq!(stopped.message, "Stopped before acting on \"Save\".");
        watcher.stop = false;
        watcher.shown.clear();

        // Delete asks first, and nothing is shown as running or run until approved.
        let asked = run_on_window(
            &form.target,
            "click Delete draft",
            false,
            None,
            &mut watcher,
        )
        .1;
        assert_eq!(
            asked.outcome,
            StepOutcome::NeedsConfirmation(Impact::Delete)
        );
        assert!(watcher.shown.is_empty());
        assert!(inside(
            asked.bounds.expect("the control to confirm is outlined"),
            form.window_bounds()
        ));
        let detail = asked.confirmation.expect("the exact action to approve");
        assert_eq!(detail.target, "Delete draft");

        // The administrator control stays blocked, approved or not.
        let blocked = run_on_window(
            &form.target,
            "click Run as administrator",
            false,
            None,
            &mut watcher,
        )
        .1;
        assert_eq!(blocked.outcome, StepOutcome::Blocked);
        assert!(watcher.shown.is_empty());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(form.field("saved"), "1");
        assert_eq!(form.field("deleted"), "0");
        assert_eq!(form.field("admin"), "0");

        let approved = run_approved(&form.target, &detail, &mut watcher).1;
        assert_eq!(
            approved.outcome,
            StepOutcome::Completed(Verification::Verified),
            "{}",
            approved.message
        );
        assert_eq!(approved.message, "Done: clicked \"Delete draft\".");
        form.wait_for("deleted", "1");
        let (preview, _) = watcher.shown.pop().expect("a preview before the delete");
        assert!(preview.approved);
        assert_eq!(form.field("admin"), "0");
    }

    #[test]
    fn a_dialog_an_action_opens_is_followed_and_its_risk_applies() {
        let form = Form::open();
        let mut watcher = Watcher {
            form: &form,
            shown: Vec::new(),
            stop: false,
        };

        // Clicking Clean up opens a message box. The next clause is resolved inside it, and
        // its OK carries the message's Delete, so it asks instead of running.
        let (scope, asked) = run_on_window(
            &form.target,
            "click Clean up and click OK",
            false,
            None,
            &mut watcher,
        );
        assert_eq!(
            asked.outcome,
            StepOutcome::NeedsConfirmation(Impact::Delete),
            "{} (dialogs of the form now: {:?})",
            asked.message,
            howlpc::app::driver::window::dialogs_of(HWND(form.target.hwnd as *mut _))
                .into_iter()
                .map(|hwnd| window_title(HWND(hwnd as *mut _)))
                .collect::<Vec<_>>()
        );
        assert!(asked.executed_any);
        assert_eq!(asked.dialog.as_deref(), Some("Clean up"));
        assert_ne!(scope.hwnd, form.target.hwnd, "the loop moved to the dialog");
        assert_eq!(scope.title, "Clean up");
        let detail = asked.confirmation.expect("OK in the dialog asks first");
        assert_eq!(detail.target, "OK");
        assert_eq!(form.field("cleaned"), "0");

        // Approving that exact action runs it in the dialog.
        let (_, approved) = run_approved(&scope, &detail, &mut watcher);
        assert!(
            matches!(approved.outcome, StepOutcome::Completed(_)),
            "{}",
            approved.message
        );
        form.wait_for("cleaned", "1");
    }
}
