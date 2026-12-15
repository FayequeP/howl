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
    uia::contract::{Snapshot, UiEvents, UiReader},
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
}

impl StepResult {
    fn simple(outcome: StepOutcome, message: impl Into<String>) -> Self {
        Self {
            outcome,
            message: message.into(),
            clarification: None,
            confirmation: None,
            executed_any: false,
        }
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
        reader, events, actions, command, spoken, pending, approved, None, timeout,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execute_command_in_window(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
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
                    events,
                    actions,
                    timeout,
                ),
                Resolution::Ambiguous => {
                    let message = clarifying_question(&pending.original_command, &snapshot, true)
                        .unwrap_or_else(|| {
                            "More than one target matched. Be more specific.".into()
                        });
                    StepResult {
                        outcome: StepOutcome::Ambiguous,
                        message,
                        clarification: Some(pending.clone()),
                        confirmation: None,
                        executed_any: false,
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
    execute_approved_in_window(reader, events, actions, confirmed, None, timeout)
}

/// Run a single previously confirmed sensitive action with optional active window
/// title context, then resume any remaining spoken clauses without carrying approval forward.
pub fn execute_approved_in_window(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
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
            events,
            actions,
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

fn execute_spoken(
    reader: &mut dyn UiReader,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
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
            events,
            actions,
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
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    timeout: Duration,
) -> StepResult {
    match resolver.resolve(clause, snapshot) {
        Resolution::Action(proposal) => dispatch_proposal(
            snapshot, proposal, clause, tail, None, approved, events, actions, timeout,
        ),
        Resolution::Ambiguous => {
            let message = clarifying_question(clause, snapshot, true)
                .unwrap_or_else(|| "More than one target matched. Be more specific.".into());
            StepResult {
                outcome: StepOutcome::Ambiguous,
                message,
                clarification: Some(PendingClarification {
                    original_command: clause.to_string(),
                    spoken: true,
                    remaining: tail.trim().to_string(),
                }),
                confirmation: None,
                executed_any: false,
            }
        }
        Resolution::Unmatched => StepResult::simple(
            StepOutcome::Unmatched,
            format!("Heard \"{clause}\". No matching control in the active window."),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_proposal(
    snapshot: &Snapshot,
    proposal: Proposal,
    clause: &str,
    remaining: &str,
    clarification: Option<PendingClarification>,
    approved: Option<&ConfirmationDetail>,
    events: &mut dyn UiEvents,
    actions: &mut dyn ActionExecutor,
    timeout: Duration,
) -> StepResult {
    let (proposal, target_name) =
        match assess_resolved_target(snapshot, proposal, !actions.is_simulated()) {
            Ok((proposal, element)) => (proposal, element.name.clone()),
            Err(error) => {
                return StepResult::simple(
                    StepOutcome::ActionFailed(error),
                    "The target changed before the action could run.",
                );
            }
        };

    match FixedPolicy.assess(&proposal) {
        Decision::Allow => {}
        Decision::Block => {
            return StepResult::simple(StepOutcome::Blocked, "Blocked by the safety policy.");
        }
        Decision::Confirm(impact) => {
            let matches_approval = approved.is_some_and(|confirmed| {
                confirmed.impact == impact
                    && confirmed.target == target_name
                    && confirmed.operation == proposal.action.operation
            });
            if !matches_approval {
                return StepResult {
                    outcome: StepOutcome::NeedsConfirmation(impact),
                    message: format!("Confirm \"{target_name}\" to run."),
                    clarification: None,
                    confirmation: Some(ConfirmationDetail {
                        impact,
                        target: target_name,
                        operation: proposal.action.operation,
                        clause: clause.to_string(),
                        remaining: remaining.trim().to_string(),
                        clarification,
                    }),
                    executed_any: false,
                };
            }
        }
    }

    events.discard_pending();
    let receipt = match actions.execute(&proposal.action, Route::ForegroundAllowed) {
        Ok(receipt) => receipt,
        Err(error) => {
            return StepResult::simple(
                StepOutcome::ActionFailed(error),
                format!("Could not act on \"{target_name}\"."),
            );
        }
    };
    let verification = EventVerifier.verify(receipt, events, timeout);
    let message = match verification {
        Verification::Verified => verified_summary(&target_name, &proposal.action.operation),
        Verification::Unknown => {
            format!("Sent to \"{target_name}\", but no change was confirmed.")
        }
    };
    StepResult {
        outcome: StepOutcome::Completed(verification),
        message,
        clarification: None,
        confirmation: None,
        executed_any: true,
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
    use zipline::{
        actions::FixtureExecutor,
        uia::{
            FixtureUi,
            contract::{Element, ElementRef, Role, TreeQuality},
        },
    };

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
