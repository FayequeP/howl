use std::{fs, io, path::Path, time::Duration};
use zipline::{
    actions::contract::{ActionExecutor, Operation, Route},
    brain::contract::BrainMode,
    commands::{
        clarifying_question,
        contract::{CommandResolver, Resolution},
        resolve_clarification,
        speech::{SpeechResolver, next_clause},
    },
    core::contract::StepOutcome,
    safety::{
        FixedPolicy, assess_resolved_target,
        contract::{Decision, Impact, Proposal, SafetyGate},
    },
    uia::contract::{Bounds, Snapshot, UiEvents, UiReader},
    verification::{
        EventVerifier,
        contract::{Verification, Verifier},
    },
};

pub const MODES: [BrainMode; 3] = [
    BrainMode::Disabled,
    BrainMode::LocalCpu,
    BrainMode::RemoteOptIn,
];

fn mode_key(mode: BrainMode) -> &'static str {
    match mode {
        BrainMode::Disabled => "disabled",
        BrainMode::LocalCpu => "local-cpu",
        BrainMode::RemoteOptIn => "remote-opt-in",
    }
}

pub fn mode_label(mode: BrainMode) -> &'static str {
    match mode {
        BrainMode::Disabled => "Off (rules only)",
        BrainMode::LocalCpu => "Local CPU (not installed)",
        BrainMode::RemoteOptIn => "Remote (not connected)",
    }
}

pub fn preference_on_open(
    already_open: bool,
    path: Option<&Path>,
) -> Option<(BrainMode, &'static str)> {
    if already_open {
        return None;
    }
    Some(match path.map(load_preference) {
        Some(Ok(mode)) => (mode, ""),
        Some(Err(_)) => (BrainMode::Disabled, "Could not read preference. Using Off."),
        None => (BrainMode::Disabled, "Local settings folder unavailable."),
    })
}

fn load_preference(path: &Path) -> io::Result<BrainMode> {
    let value = match fs::read_to_string(path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BrainMode::Disabled),
        Err(error) => return Err(error),
    };
    MODES
        .into_iter()
        .find(|&mode| value.trim() == mode_key(mode))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unknown provider preference"))
}

pub fn save_preference(path: &Path, mode: BrainMode) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = fs::write(&temporary, mode_key(mode)).and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingClarification {
    pub original_command: String,
    pub spoken: bool,
    pub remaining: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmationDetail {
    pub impact: Impact,
    pub target: String,
    pub operation: Operation,
    pub clause: String,
    pub remaining: String,
    pub clarification: Option<PendingClarification>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepResult {
    pub outcome: StepOutcome,
    pub message: String,
    pub clarification: Option<PendingClarification>,
    pub confirmation: Option<ConfirmationDetail>,
    pub executed_any: bool,
    /// Where the control this result is about is on screen, when it is still visible.
    pub bounds: Option<Bounds>,
}

impl StepResult {
    fn simple(outcome: StepOutcome, message: impl Into<String>) -> Self {
        Self {
            outcome,
            message: message.into(),
            clarification: None,
            confirmation: None,
            executed_any: false,
            bounds: None,
        }
    }
}

/// What Zipline is about to do, shown to the user before the action runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub text: String,
    pub bounds: Option<Bounds>,
    /// The user has just approved this exact action.
    pub approved: bool,
}

pub trait Presenter {
    /// Show the action that is about to run. Return `false` to stop before it does.
    fn about_to_act(&mut self, preview: &Preview) -> bool;
}

/// Runs every action without showing it first.
pub struct NoPresenter;

impl Presenter for NoPresenter {
    fn about_to_act(&mut self, _preview: &Preview) -> bool {
        true
    }
}

/// Run a spoken voice command against a live (or test) UI driver.
/// Sensitive actions return `StepOutcome::NeedsConfirmation` with `ConfirmationDetail`
/// until the user explicitly approves that exact action via `execute_approved`.
#[allow(clippy::too_many_arguments)]
pub fn execute_command(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    command: &str,
    spoken: bool,
    pending: Option<&PendingClarification>,
    approved: Option<&ConfirmationDetail>,
    timeout: Duration,
) -> StepResult {
    execute_command_in_window(
        reader,
        events,
        actions,
        &mut NoPresenter,
        command,
        spoken,
        pending,
        approved,
        None,
        timeout,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execute_command_in_window(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    presenter: &mut dyn Presenter,
    command: &str,
    _spoken: bool,
    pending: Option<&PendingClarification>,
    approved: Option<&ConfirmationDetail>,
    window_title: Option<&str>,
    timeout: Duration,
) -> StepResult {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return StepResult::simple(StepOutcome::Unmatched, "No speech captured.");
    }

    if let Some(pending) = pending {
        let snapshot = reader.snapshot();
        if let Some(resolution) =
            resolve_clarification(&pending.original_command, trimmed, &snapshot, true)
        {
            let mut result = match resolution {
                Resolution::Action(proposal) => dispatch_proposal(
                    &snapshot,
                    proposal,
                    trimmed,
                    &pending.remaining,
                    Some(PendingClarification {
                        original_command: pending.original_command.clone(),
                        spoken: true,
                        remaining: String::new(),
                    }),
                    approved,
                    reader,
                    events,
                    actions,
                    presenter,
                    timeout,
                ),
                Resolution::Ambiguous => {
                    let message = clarifying_question(&pending.original_command, &snapshot, true)
                        .unwrap_or_else(|| {
                            "More than one target matched. Be more specific.".into()
                        });
                    StepResult {
                        clarification: Some(pending.clone()),
                        ..StepResult::simple(StepOutcome::Ambiguous, message)
                    }
                }
                Resolution::Unmatched => StepResult::simple(
                    StepOutcome::Unmatched,
                    "No matching control found in the active window.",
                ),
            };
            if result.outcome == StepOutcome::Completed(Verification::Verified)
                && !pending.remaining.trim().is_empty()
            {
                let mut rest = execute_spoken(
                    reader,
                    events,
                    actions,
                    presenter,
                    &pending.remaining,
                    None,
                    window_title,
                    timeout,
                );
                rest.executed_any = true;
                return rest;
            }
            if matches!(result.outcome, StepOutcome::Completed(_)) {
                result.executed_any = true;
            }
            return result;
        }
    }

    execute_spoken(
        reader,
        events,
        actions,
        presenter,
        trimmed,
        approved,
        window_title,
        timeout,
    )
}

/// Run a single previously confirmed sensitive action, then resume any remaining
/// spoken clauses without carrying approval forward.
#[cfg_attr(not(test), allow(dead_code))]
pub fn execute_approved(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    confirmed: &ConfirmationDetail,
    timeout: Duration,
) -> StepResult {
    execute_approved_in_window(
        reader,
        events,
        actions,
        &mut NoPresenter,
        confirmed,
        None,
        timeout,
    )
}

/// Run a single previously confirmed sensitive action with optional active window
/// title context, then resume any remaining spoken clauses without carrying approval forward.
pub fn execute_approved_in_window(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    presenter: &mut dyn Presenter,
    confirmed: &ConfirmationDetail,
    window_title: Option<&str>,
    timeout: Duration,
) -> StepResult {
    let mut step = if let Some(pending) = &confirmed.clarification {
        let single_pending = PendingClarification {
            original_command: pending.original_command.clone(),
            spoken: pending.spoken,
            remaining: String::new(),
        };
        execute_command_in_window(
            reader,
            events,
            actions,
            presenter,
            &confirmed.clause,
            true,
            Some(&single_pending),
            Some(confirmed),
            window_title,
            timeout,
        )
    } else {
        let snapshot = reader.snapshot();
        let resolver = match window_title {
            Some(title) => SpeechResolver::default().with_window_title(title),
            None => SpeechResolver::default(),
        };
        execute_clause(
            &snapshot,
            &resolver,
            &confirmed.clause,
            &confirmed.remaining,
            Some(confirmed),
            reader,
            events,
            actions,
            presenter,
            timeout,
        )
    };
    if step.outcome == StepOutcome::Completed(Verification::Verified)
        && !confirmed.remaining.trim().is_empty()
    {
        let mut rest = execute_spoken(
            reader,
            events,
            actions,
            presenter,
            &confirmed.remaining,
            None,
            window_title,
            timeout,
        );
        rest.executed_any = true;
        return rest;
    }
    if matches!(step.outcome, StepOutcome::Completed(_)) {
        step.executed_any = true;
    }
    step
}

#[allow(clippy::too_many_arguments)]
fn execute_spoken(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    presenter: &mut dyn Presenter,
    transcript: &str,
    mut approved: Option<&ConfirmationDetail>,
    window_title: Option<&str>,
    timeout: Duration,
) -> StepResult {
    let resolver = match window_title {
        Some(title) => SpeechResolver::default().with_window_title(title),
        None => SpeechResolver::default(),
    };
    let mut remaining = transcript.trim();
    let mut executed_any = false;
    let mut last = StepResult::simple(StepOutcome::Unmatched, "No speech captured.");
    while !remaining.is_empty() {
        let snapshot = reader.snapshot();
        let (clause, tail) = next_clause(remaining, &snapshot);
        let clause_approval = approved.take();
        last = execute_clause(
            &snapshot,
            &resolver,
            clause,
            tail,
            clause_approval,
            reader,
            events,
            actions,
            presenter,
            timeout,
        );
        if matches!(last.outcome, StepOutcome::Completed(_)) {
            executed_any = true;
        }
        last.executed_any = executed_any;
        if last.outcome != StepOutcome::Completed(Verification::Verified) {
            return last;
        }
        remaining = tail;
    }
    last
}

#[allow(clippy::too_many_arguments)]
fn execute_clause(
    snapshot: &Snapshot,
    resolver: &dyn CommandResolver,
    clause: &str,
    tail: &str,
    approved: Option<&ConfirmationDetail>,
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    presenter: &mut dyn Presenter,
    timeout: Duration,
) -> StepResult {
    match resolver.resolve(clause, snapshot) {
        Resolution::Action(proposal) => dispatch_proposal(
            snapshot, proposal, clause, tail, None, approved, reader, events, actions, presenter,
            timeout,
        ),
        Resolution::Ambiguous => {
            let message = clarifying_question(clause, snapshot, true)
                .unwrap_or_else(|| "More than one target matched. Be more specific.".into());
            StepResult {
                clarification: Some(PendingClarification {
                    original_command: clause.to_string(),
                    spoken: true,
                    remaining: tail.trim().to_string(),
                }),
                ..StepResult::simple(StepOutcome::Ambiguous, message)
            }
        }
        Resolution::Unmatched => StepResult::simple(
            StepOutcome::Unmatched,
            format!("Heard \"{clause}\". No matching control in the active window."),
        ),
    }
}

/// Decide, show and run one resolved action. A routine action runs without asking;
/// send, delete, pay, install and permission changes need the user's approval of that
/// exact action first, and administrator or UAC targets are never run.
#[allow(clippy::too_many_arguments)]
fn dispatch_proposal(
    snapshot: &Snapshot,
    proposal: Proposal,
    clause: &str,
    remaining: &str,
    clarification: Option<PendingClarification>,
    approved: Option<&ConfirmationDetail>,
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    presenter: &mut dyn Presenter,
    timeout: Duration,
) -> StepResult {
    let (proposal, target_name) = match assess_resolved_target(snapshot, proposal, false) {
        Ok((proposal, element)) => (proposal, element.name.clone()),
        Err(error) => {
            return StepResult::simple(
                StepOutcome::ActionFailed(error),
                "The target changed before the action could run.",
            );
        }
    };
    let target = proposal.action.target;
    let shown_name = brief(&target_name, NAME_LIMIT);

    let mut was_approved = false;
    match FixedPolicy.assess(&proposal) {
        Decision::Allow => {}
        Decision::Block => {
            return StepResult {
                bounds: reader.bounds(target),
                ..StepResult::simple(
                    StepOutcome::Blocked,
                    "Blocked: Zipline never runs administrator actions.",
                )
            };
        }
        Decision::Confirm(impact) => {
            was_approved = approved.is_some_and(|confirmed| {
                confirmed.impact == impact
                    && confirmed.target == target_name
                    && confirmed.operation == proposal.action.operation
            });
            if !was_approved {
                return StepResult {
                    confirmation: Some(ConfirmationDetail {
                        impact,
                        target: target_name.clone(),
                        operation: proposal.action.operation,
                        clause: clause.to_string(),
                        remaining: remaining.trim().to_string(),
                        clarification,
                    }),
                    bounds: reader.bounds(target),
                    ..StepResult::simple(
                        StepOutcome::NeedsConfirmation(impact),
                        format!("Confirm \"{shown_name}\" to run."),
                    )
                };
            }
        }
    }

    let preview = Preview {
        text: intent(&shown_name, &proposal.action.operation),
        bounds: reader.bounds(target),
        approved: was_approved,
    };
    if !presenter.about_to_act(&preview) {
        return StepResult {
            bounds: preview.bounds,
            ..StepResult::simple(
                StepOutcome::Stopped,
                format!("Stopped before acting on \"{shown_name}\"."),
            )
        };
    }

    events.discard_pending();
    let receipt = match actions.execute(&proposal.action, Route::ForegroundAllowed) {
        Ok(receipt) => receipt,
        Err(error) => {
            return StepResult {
                bounds: reader.bounds(target),
                ..StepResult::simple(
                    StepOutcome::ActionFailed(error),
                    format!("Could not act on \"{shown_name}\"."),
                )
            };
        }
    };
    let verification = EventVerifier.verify(receipt, events, timeout);
    let message = match verification {
        Verification::Verified => verified_summary(&shown_name, &proposal.action.operation),
        Verification::Unknown => {
            format!("Sent to \"{shown_name}\", but no change was confirmed.")
        }
    };
    StepResult {
        executed_any: true,
        bounds: reader.bounds(target),
        ..StepResult::simple(StepOutcome::Completed(verification), message)
    }
}

const PREVIEW_TEXT_LIMIT: usize = 28;
/// A control's name is cut to this many characters in a hint, so the words after it,
/// which say what happened, always fit in the label.
const NAME_LIMIT: usize = 32;

fn brief(text: &str, limit: usize) -> String {
    if text.chars().count() > limit {
        let head: String = text.chars().take(limit - 1).collect();
        format!("{}…", head.trim_end())
    } else {
        text.to_string()
    }
}

fn intent(target: &str, operation: &Operation) -> String {
    let shown = |text: &str| brief(text, PREVIEW_TEXT_LIMIT);
    match operation {
        Operation::Invoke => format!("Clicking \"{target}\""),
        Operation::SetValue(text) if text.is_empty() => format!("Clearing \"{target}\""),
        Operation::SetValue(text) => format!("Typing \"{}\" into \"{target}\"", shown(text)),
        Operation::Append(text) | Operation::AppendSpoken(text) => {
            format!("Adding \"{}\" to \"{target}\"", shown(text))
        }
        Operation::Toggle => format!("Toggling \"{target}\""),
        Operation::Select => format!("Selecting \"{target}\""),
        Operation::Scroll { .. } => format!("Scrolling \"{target}\""),
        Operation::Explorer(_) => format!("Changing \"{target}\""),
    }
}

fn verified_summary(target: &str, operation: &Operation) -> String {
    match operation {
        Operation::Invoke => format!("Done: clicked \"{target}\"."),
        Operation::SetValue(text) if text.is_empty() => format!("Done: cleared \"{target}\"."),
        Operation::SetValue(_) => format!("Done: updated \"{target}\"."),
        Operation::Append(_) | Operation::AppendSpoken(_) => {
            format!("Done: appended to \"{target}\".")
        }
        Operation::Toggle => format!("Done: toggled \"{target}\"."),
        Operation::Select => format!("Done: selected \"{target}\"."),
        Operation::Scroll { .. } => format!("Done: scrolled \"{target}\"."),
        Operation::Explorer(_) => format!("Done: changed \"{target}\"."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use std::{cell::RefCell, rc::Rc};
    use zipline::{
        actions::{
            FixtureExecutor,
            contract::{Action, ActionError, Receipt},
        },
        uia::{
            FixtureUi,
            contract::{Element, ElementRef, Role, TreeQuality},
        },
    };

    const SAVE_BOUNDS: Bounds = Bounds {
        left: 40,
        top: 60,
        right: 140,
        bottom: 92,
    };

    /// What a person watching the screen would see, in order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Seen {
        Preview(Preview),
        Acted(Operation),
    }

    type Log = Rc<RefCell<Vec<Seen>>>;

    /// A reader that knows where its controls are, as the live reader does.
    struct PlacedUi(FixtureUi);

    impl UiReader for PlacedUi {
        fn snapshot(&mut self) -> Snapshot {
            self.0.snapshot()
        }

        fn bounds(&mut self, element: ElementRef) -> Option<Bounds> {
            (element.id == 1).then_some(SAVE_BOUNDS)
        }
    }

    /// An executor that is not flagged as a simulation, so the policy treats it as a
    /// live window.
    struct LiveLike {
        inner: FixtureExecutor,
        log: Log,
    }

    impl ActionExecutor for LiveLike {
        fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
            self.log
                .borrow_mut()
                .push(Seen::Acted(action.operation.clone()));
            self.inner.execute(action, route)
        }
    }

    /// Records each preview and stops once \`allow\` actions have been shown.
    struct Watcher {
        log: Log,
        allow: usize,
    }

    impl Presenter for Watcher {
        fn about_to_act(&mut self, preview: &Preview) -> bool {
            self.log.borrow_mut().push(Seen::Preview(preview.clone()));
            let go = self.allow > 0;
            self.allow = self.allow.saturating_sub(1);
            go
        }
    }

    struct Silent;

    impl UiEvents for Silent {
        fn discard_pending(&mut self) {}

        fn next_event(&mut self, _timeout: Duration) -> Option<zipline::uia::contract::UiEvent> {
            None
        }
    }

    fn form() -> Snapshot {
        fixture_snapshot(&[
            (1, Role::Button, "Save"),
            (2, Role::Edit, "File name"),
            (3, Role::Button, "Send"),
            (4, Role::Button, "Delete draft"),
            (5, Role::Button, "Pay now"),
            (6, Role::Button, "Install update"),
            (7, Role::Button, "Allow access"),
            (8, Role::Button, "Run as administrator"),
            (9, Role::Button, "Cancel"),
            (
                10,
                Role::Button,
                "Export the quarterly report to the shared finance folder",
            ),
        ])
    }

    fn run_live(
        command: &str,
        allow: usize,
        approved: Option<&ConfirmationDetail>,
    ) -> (StepResult, Vec<Seen>) {
        let snapshot = form();
        let log = Log::default();
        let mut reader = PlacedUi(FixtureUi::new(snapshot.clone(), []));
        let mut events = FixtureUi::new(snapshot.clone(), []);
        let mut actions = LiveLike {
            inner: FixtureExecutor::new(snapshot, events.event_sink()),
            log: log.clone(),
        };
        let mut watcher = Watcher {
            log: log.clone(),
            allow,
        };
        let result = match approved {
            Some(confirmed) => execute_approved_in_window(
                &mut reader,
                &mut events,
                &mut actions,
                &mut watcher,
                confirmed,
                None,
                Duration::from_millis(200),
            ),
            None => execute_command_in_window(
                &mut reader,
                &mut events,
                &mut actions,
                &mut watcher,
                command,
                false,
                None,
                None,
                None,
                Duration::from_millis(200),
            ),
        };
        let seen = log.borrow().clone();
        (result, seen)
    }

    #[test]
    fn a_routine_action_on_a_live_window_is_outlined_then_runs_without_asking() {
        let (result, seen) = run_live("click Save", usize::MAX, None);
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert_eq!(result.message, "Done: clicked \"Save\".");
        assert_eq!(result.confirmation, None);
        assert_eq!(result.bounds, Some(SAVE_BOUNDS));
        assert_eq!(
            seen,
            [
                Seen::Preview(Preview {
                    text: "Clicking \"Save\"".into(),
                    bounds: Some(SAVE_BOUNDS),
                    approved: false,
                }),
                Seen::Acted(Operation::Invoke),
            ]
        );

        let (typed, seen) = run_live("type quarterly report into File name", usize::MAX, None);
        assert_eq!(
            typed.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert_eq!(typed.message, "Done: updated \"File name\".");
        assert_eq!(typed.bounds, None);
        assert_eq!(
            seen,
            [
                Seen::Preview(Preview {
                    text: "Typing \"quarterly report\" into \"File name\"".into(),
                    bounds: None,
                    approved: false,
                }),
                Seen::Acted(Operation::SetValue("quarterly report".into())),
            ]
        );
    }

    #[test]
    fn send_delete_pay_install_and_permissions_ask_first_and_admin_stays_blocked() {
        for (name, impact) in [
            ("Send", Impact::Send),
            ("Delete draft", Impact::Delete),
            ("Pay now", Impact::Pay),
            ("Install update", Impact::Install),
            ("Allow access", Impact::Permissions),
        ] {
            let (asked, seen) = run_live(&format!("click {name}"), usize::MAX, None);
            assert_eq!(
                asked.outcome,
                StepOutcome::NeedsConfirmation(impact),
                "{name}"
            );
            assert_eq!(seen, [], "{name} must not be shown as running or be run");
            let detail = asked.confirmation.expect("the exact action to approve");
            assert_eq!(detail.target, name);

            let (approved, seen) = run_live("", usize::MAX, Some(&detail));
            assert_eq!(
                approved.outcome,
                StepOutcome::Completed(Verification::Verified),
                "{name}"
            );
            assert!(
                matches!(&seen[..], [Seen::Preview(preview), Seen::Acted(Operation::Invoke)] if preview.approved),
                "{name}: {seen:?}"
            );
        }

        let (blocked, seen) = run_live("click Run as administrator", usize::MAX, None);
        assert_eq!(blocked.outcome, StepOutcome::Blocked);
        assert_eq!(
            blocked.message,
            "Blocked: Zipline never runs administrator actions."
        );
        assert_eq!(seen, []);
    }

    #[test]
    fn a_long_control_name_is_shortened_so_the_result_still_reads() {
        let (result, seen) = run_live(
            "click Export the quarterly report to the shared finance folder",
            usize::MAX,
            None,
        );
        assert_eq!(
            result.message,
            "Done: clicked \"Export the quarterly report to…\"."
        );
        assert!(
            matches!(&seen[..], [Seen::Preview(preview), Seen::Acted(Operation::Invoke)]
                if preview.text == "Clicking \"Export the quarterly report to…\""),
            "{seen:?}"
        );
    }

    #[test]
    fn stopping_while_an_action_is_only_shown_means_it_never_runs() {
        let (stopped, seen) = run_live("click Save", 0, None);
        assert_eq!(stopped.outcome, StepOutcome::Stopped);
        assert_eq!(stopped.message, "Stopped before acting on \"Save\".");
        assert!(!stopped.executed_any);
        assert!(matches!(&seen[..], [Seen::Preview(_)]), "{seen:?}");

        let (midway, seen) = run_live("click Save and click Cancel", 1, None);
        assert_eq!(midway.outcome, StepOutcome::Stopped);
        assert_eq!(midway.message, "Stopped before acting on \"Cancel\".");
        assert!(midway.executed_any);
        assert!(
            matches!(
                &seen[..],
                [
                    Seen::Preview(_),
                    Seen::Acted(Operation::Invoke),
                    Seen::Preview(_)
                ]
            ),
            "{seen:?}"
        );
    }

    #[test]
    fn an_action_the_app_does_not_confirm_is_reported_as_sent_not_done() {
        let snapshot = form();
        let mut reader = FixtureUi::new(snapshot.clone(), []);
        let sink = FixtureUi::new(snapshot.clone(), []);
        let mut actions = FixtureExecutor::new(snapshot, sink.event_sink());
        let result = execute_command_in_window(
            &mut reader,
            &mut Silent,
            &mut actions,
            &mut NoPresenter,
            "click Save",
            false,
            None,
            None,
            None,
            Duration::from_millis(50),
        );
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Unknown)
        );
        assert_eq!(
            result.message,
            "Sent to \"Save\", but no change was confirmed."
        );
        assert!(result.executed_any);
    }

    #[test]
    fn a_long_typed_value_is_shortened_in_the_preview() {
        let text = intent(
            "Notes",
            &Operation::SetValue("the quick brown fox jumps over the lazy dog".into()),
        );
        assert_eq!(
            text,
            "Typing \"the quick brown fox jumps o…\" into \"Notes\""
        );
        assert_eq!(
            intent("Notes", &Operation::SetValue(String::new())),
            "Clearing \"Notes\""
        );
    }

    fn fixture_snapshot(items: &[(u64, Role, &str)]) -> Snapshot {
        Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: items
                .iter()
                .map(|&(id, role, name)| Element {
                    reference: ElementRef { snapshot: 1, id },
                    role,
                    name: name.into(),
                })
                .collect(),
        }
    }

    fn run_fixture(
        snapshot: Snapshot,
        command: &str,
        pending: Option<&PendingClarification>,
        approved: Option<&ConfirmationDetail>,
    ) -> StepResult {
        let mut reader = FixtureUi::new(snapshot.clone(), []);
        let mut events = FixtureUi::new(snapshot.clone(), []);
        let mut actions = FixtureExecutor::new(snapshot, events.event_sink());
        execute_command(
            &mut reader,
            &mut events,
            &mut actions,
            command,
            true,
            pending,
            approved,
            Duration::from_millis(200),
        )
    }

    #[test]
    fn tray_dictation_keeps_explorer_phrases_in_the_value() {
        let snapshot = fixture_snapshot(&[(1, Role::Edit, "Notes")]);
        for text in [
            "meeting notes then create a checklist",
            "meeting notes then create folder Receipts",
        ] {
            let result = run_fixture(snapshot.clone(), &format!("type {text}"), None, None);
            assert_eq!(
                result.outcome,
                StepOutcome::Completed(Verification::Verified)
            );
            assert_eq!(next_clause(&format!("type {text}"), &snapshot).1, "");
        }
    }

    #[test]
    fn runs_spoken_steps_by_partial_name_and_asks_clarifying_question_when_ambiguous() {
        let wiki = fixture_snapshot(&[
            (1, Role::Edit, "Search Wikipedia"),
            (2, Role::Button, "Save response"),
        ]);
        let result = run_fixture(wiki, "search Rust", None, None);
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(result.message.contains("Search Wikipedia"));
        assert!(result.clarification.is_none());

        let ambiguous = fixture_snapshot(&[
            (1, Role::Edit, "Address and search bar"),
            (2, Role::Edit, "Search Wikipedia"),
            (3, Role::Button, "Save"),
        ]);
        let ask = run_fixture(ambiguous.clone(), "search Rust", None, None);
        assert_eq!(ask.outcome, StepOutcome::Ambiguous);
        assert_eq!(
            ask.message,
            "Which one: \"Address and search bar\" or \"Search Wikipedia\"?"
        );
        let pending = ask.clarification.expect("stores pending clarification");
        let resolved = run_fixture(ambiguous, "Wikipedia", Some(&pending), None);
        assert_eq!(
            resolved.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(resolved.message.contains("Search Wikipedia"));
        assert!(resolved.clarification.is_none());

        // Resuming remaining spoken clauses after clarifying an earlier ambiguous clause.
        let chained = fixture_snapshot(&[
            (1, Role::Button, "Search Wikipedia"),
            (2, Role::Button, "Search docs"),
            (3, Role::Button, "Save"),
        ]);
        let ask_chained = run_fixture(chained.clone(), "click Search and click Save", None, None);
        assert_eq!(ask_chained.outcome, StepOutcome::Ambiguous);
        let pending_chained = ask_chained
            .clarification
            .expect("stores pending clarification with remaining clause");
        assert_eq!(pending_chained.remaining, "click Save");
        let resumed = run_fixture(chained, "Wikipedia", Some(&pending_chained), None);
        assert_eq!(
            resumed.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(resumed.message.contains("Save"));
        assert!(resumed.executed_any);
        assert!(resumed.clarification.is_none());
    }

    #[test]
    fn spoken_sensitive_actions_require_explicit_approval_and_blocked_stay_blocked() {
        let snap = fixture_snapshot(&[
            (1, Role::Button, "Delete draft"),
            (2, Role::Button, "Delete all"),
            (3, Role::Button, "Run as administrator"),
            (4, Role::Button, "Save"),
        ]);
        let unapproved = run_fixture(
            snap.clone(),
            "click Delete draft and click Delete all",
            None,
            None,
        );
        assert_eq!(
            unapproved.outcome,
            StepOutcome::NeedsConfirmation(Impact::Delete)
        );
        let detail = unapproved
            .confirmation
            .expect("returns confirmation detail for spoken sensitive action");
        assert_eq!(detail.target, "Delete draft");
        assert_eq!(detail.impact, Impact::Delete);
        assert_eq!(detail.remaining, "click Delete all");

        // Approving the first sensitive action must NOT approve the second sensitive action.
        let mut reader = FixtureUi::new(snap.clone(), []);
        let mut events = FixtureUi::new(snap.clone(), []);
        let mut actions = FixtureExecutor::new(snap.clone(), events.event_sink());
        let after_first = execute_approved(
            &mut reader,
            &mut events,
            &mut actions,
            &detail,
            Duration::from_millis(200),
        );
        assert_eq!(
            after_first.outcome,
            StepOutcome::NeedsConfirmation(Impact::Delete)
        );
        assert!(after_first.executed_any);
        let second = after_first
            .confirmation
            .expect("second sensitive clause asks for its own confirmation");
        assert_eq!(second.target, "Delete all");

        // A later unmatched clause marks executed_any so callers do not retry earlier verified steps.
        let partial_miss = run_fixture(snap.clone(), "click Save and click Missing", None, None);
        assert_eq!(partial_miss.outcome, StepOutcome::Unmatched);
        assert!(partial_miss.executed_any);

        let blocked = run_fixture(snap, "click run as administrator", None, Some(&detail));
        assert_eq!(blocked.outcome, StepOutcome::Blocked);
    }

    #[test]
    fn tray_executes_spoken_edit_targeting_active_notepad_window_even_when_misheard() {
        let snap = fixture_snapshot(&[(1, Role::Edit, "Text Editor"), (2, Role::Button, "File")]);
        let mut reader = FixtureUi::new(snap.clone(), []);
        let mut events = FixtureUi::new(snap.clone(), []);
        let mut actions = FixtureExecutor::new(snap, events.event_sink());
        let result = execute_command_in_window(
            &mut reader,
            &mut events,
            &mut actions,
            &mut NoPresenter,
            "type hello world inside the not bad",
            true,
            None,
            None,
            Some("Untitled - Notepad"),
            Duration::from_millis(200),
        );
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(result.message.contains("Text Editor"), "{}", result.message);

        // Approved sensitive action (and remaining spoken clause) retains the active window title.
        let sensitive_snap = fixture_snapshot(&[
            (1, Role::Edit, "Text Editor"),
            (2, Role::Button, "Delete draft"),
        ]);
        let mut reader = FixtureUi::new(sensitive_snap.clone(), []);
        let mut events = FixtureUi::new(sensitive_snap.clone(), []);
        let mut actions = FixtureExecutor::new(sensitive_snap.clone(), events.event_sink());
        let pending = execute_command_in_window(
            &mut reader,
            &mut events,
            &mut actions,
            &mut NoPresenter,
            "click Delete draft and type hello world inside the not bad",
            true,
            None,
            None,
            Some("Untitled - Notepad"),
            Duration::from_millis(200),
        );
        assert_eq!(
            pending.outcome,
            StepOutcome::NeedsConfirmation(Impact::Delete)
        );
        let detail = pending.confirmation.expect("returns confirmation detail");
        let mut reader = FixtureUi::new(sensitive_snap.clone(), []);
        let mut events = FixtureUi::new(sensitive_snap.clone(), []);
        let mut actions = FixtureExecutor::new(sensitive_snap, events.event_sink());
        let resumed = execute_approved_in_window(
            &mut reader,
            &mut events,
            &mut actions,
            &mut NoPresenter,
            &detail,
            Some("Untitled - Notepad"),
            Duration::from_millis(200),
        );
        assert_eq!(
            resumed.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert!(
            resumed.message.contains("Text Editor"),
            "{}",
            resumed.message
        );
    }

    #[test]
    fn saves_and_replaces_preferences_and_rejects_bad_data() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("zipline-{}-{unique}", std::process::id()));
        let path = directory.join("provider");
        assert_eq!(load_preference(&path).unwrap(), BrainMode::Disabled);
        for mode in MODES {
            save_preference(&path, mode).unwrap();
            assert_eq!(load_preference(&path).unwrap(), mode);
            assert_eq!(preference_on_open(true, Some(&path)), None);
            assert_eq!(preference_on_open(false, Some(&path)), Some((mode, "")));
        }
        fs::write(&path, "unrecognized").unwrap();
        assert_eq!(
            load_preference(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
