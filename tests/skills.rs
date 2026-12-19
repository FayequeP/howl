use howlpc::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    commands::Grammar,
    core::contract::{Engine, SkillOutcome, SkillStop},
    safety::{FixedPolicy, contract::Impact},
    skills::{
        AnchorReplayer, FileSkills, MemoryRecorder, capture_verified,
        contract::{
            Anchor, RecordingUnavailable, ReplayResolution, Skill, SkillRecorder, SkillReplayer,
            SkillStep, SkillStore,
        },
        decode_skills, encode_skills, postcondition, step_from_action,
    },
    uia::{
        FixtureEventSink, FixtureUi,
        contract::{
            ChangeKind, Element, ElementRef, Role, Snapshot, TreeQuality, UiEvent, UiReader,
        },
    },
    verification::{EventVerifier, contract::Verification},
};
use std::{cell::RefCell, rc::Rc, time::Duration};

const TIMEOUT: Duration = Duration::from_millis(100);

fn element(version: u64, id: u64, role: Role, name: &str) -> Element {
    Element {
        reference: ElementRef {
            snapshot: version,
            id,
        },
        role,
        name: name.into(),
    }
}

fn snapshot(version: u64, elements: &[(u64, Role, &str)]) -> Snapshot {
    Snapshot {
        version,
        quality: TreeQuality::Usable,
        elements: elements
            .iter()
            .map(|(id, role, name)| element(version, *id, *role, name))
            .collect(),
    }
}

fn anchor(role: Role, name: &str) -> Anchor {
    Anchor {
        role,
        name: name.into(),
    }
}

fn editor() -> Snapshot {
    snapshot(
        1,
        &[
            (1, Role::Edit, "Message"),
            (2, Role::Button, "Save"),
            (3, Role::Button, "Discard"),
        ],
    )
}

fn saved() -> Snapshot {
    let mut after = editor();
    after.version = 2;
    for element in &mut after.elements {
        element.reference.snapshot = 2;
    }
    after.elements.push(element(2, 9, Role::Other, "Saved"));
    after
}

fn note_skill() -> Skill {
    Skill {
        name: "save note".into(),
        steps: vec![
            SkillStep::SetFromParameter {
                anchor: anchor(Role::Edit, "Message"),
                parameter: "text".into(),
            },
            SkillStep::Act {
                anchor: anchor(Role::Button, "Save"),
                operation: Operation::Invoke,
            },
            SkillStep::CheckPresent(anchor(Role::Other, "Saved")),
        ],
    }
}

/// The UI changes to `after` once Save is invoked, and every action emits its evidence.
struct ScriptedDesktop {
    current: Rc<RefCell<Snapshot>>,
    after: Snapshot,
    sink: FixtureEventSink,
    executed: Vec<Action>,
}

impl ActionExecutor for ScriptedDesktop {
    fn is_simulated(&self) -> bool {
        true
    }

    fn execute(&mut self, action: &Action, _route: Route) -> Result<Receipt, ActionError> {
        let current = self.current.borrow().clone();
        let Some(target) = current
            .elements
            .iter()
            .find(|element| element.reference == action.target)
        else {
            return Err(ActionError::StaleTarget);
        };
        let kind = match action.operation {
            Operation::Explorer(_) => return Err(ActionError::Unavailable),
            Operation::SetValue(_) => ChangeKind::ValueChanged,
            _ => ChangeKind::Invoked,
        };
        let expected = UiEvent {
            source: action.target,
            kind,
        };
        self.sink.emit(expected);
        if target.name == "Save" {
            *self.current.borrow_mut() = self.after.clone();
        }
        self.executed.push(action.clone());
        Ok(Receipt { expected })
    }
}

struct SharedReader(Rc<RefCell<Snapshot>>);

impl UiReader for SharedReader {
    fn snapshot(&mut self) -> Snapshot {
        self.0.borrow().clone()
    }

    fn value(&mut self, _element: ElementRef) -> Option<String> {
        Some(String::new())
    }
}

fn replay(
    start: Snapshot,
    after: Snapshot,
    skill: &Skill,
    parameters: &[(&str, &str)],
) -> (SkillOutcome, Vec<Action>) {
    let current = Rc::new(RefCell::new(start));
    let mut events = FixtureUi::default();
    let mut desktop = ScriptedDesktop {
        current: current.clone(),
        after,
        sink: events.event_sink(),
        executed: Vec::new(),
    };
    let outcome = Engine {
        reader: &mut SharedReader(current),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut desktop,
        verifier: &mut EventVerifier,
    }
    .run_skill(&AnchorReplayer, skill, parameters, TIMEOUT);
    (outcome, desktop.executed)
}

#[test]
fn verified_append_round_trips_and_replays_with_the_supplied_parameter() {
    let snapshot = editor();
    let target = snapshot.elements[0].reference;
    let mut recorder = MemoryRecorder::default();
    recorder.start("add note").unwrap();
    assert_eq!(
        capture_verified(
            &mut recorder,
            &Action {
                target,
                operation: Operation::Append(" milk".into())
            },
            Verification::Verified,
            &snapshot,
            &snapshot,
            &[("suffix", " milk")],
        ),
        Ok(true)
    );
    let recorded = recorder.finish().unwrap();
    let encoded = encode_skills([&recorded]);
    assert!(!encoded.contains("milk"));
    let decoded = decode_skills(&encoded).unwrap();
    let step = &decoded[0].steps[0];
    assert_eq!(
        AnchorReplayer.resolve_step(step, &snapshot, &[("suffix", " eggs")]),
        ReplayResolution::Action(Action {
            target,
            operation: Operation::Append(" eggs".into())
        })
    );
    assert_eq!(
        AnchorReplayer.resolve_step(step, &snapshot, &[]),
        ReplayResolution::Unresolved
    );
}

#[test]
fn verified_steps_are_recorded_with_anchors_parameters_and_postconditions() {
    let before = editor();
    let after = saved();
    let mut recorder = MemoryRecorder::default();
    let parameters = [("text", "Buy milk")];
    recorder.start("save note").unwrap();

    let typed = Action {
        target: before.elements[0].reference,
        operation: Operation::SetValue("Buy milk".into()),
    };
    assert_eq!(
        capture_verified(
            &mut recorder,
            &typed,
            Verification::Verified,
            &before,
            &before,
            &parameters,
        ),
        Ok(true),
    );
    let unverified = Action {
        target: before.elements[2].reference,
        operation: Operation::Invoke,
    };
    assert_eq!(
        capture_verified(
            &mut recorder,
            &unverified,
            Verification::Unknown,
            &before,
            &before,
            &parameters,
        ),
        Ok(false),
    );
    let save = Action {
        target: before.elements[1].reference,
        operation: Operation::Invoke,
    };
    assert_eq!(
        capture_verified(
            &mut recorder,
            &save,
            Verification::Verified,
            &before,
            &after,
            &parameters
        ),
        Ok(true),
    );

    assert_eq!(recorder.finish(), Ok(note_skill()));
    assert!(!recorder.is_recording());
}

#[test]
fn recorder_rejects_steps_outside_a_recording() {
    let mut recorder = MemoryRecorder::default();
    let step = SkillStep::CheckPresent(anchor(Role::Button, "Save"));
    assert_eq!(recorder.capture(step.clone()), Err(RecordingUnavailable));
    assert_eq!(recorder.finish(), Err(RecordingUnavailable));
    assert_eq!(recorder.start(" "), Err(RecordingUnavailable));
    recorder.start("empty").unwrap();
    assert_eq!(recorder.start("again"), Err(RecordingUnavailable));
    assert_eq!(recorder.finish(), Err(RecordingUnavailable));
}

#[test]
fn ambiguous_or_missing_targets_are_not_recorded() {
    let mut duplicated = editor();
    duplicated
        .elements
        .push(element(1, 4, Role::Button, "save"));
    let save = Action {
        target: duplicated.elements[1].reference,
        operation: Operation::Invoke,
    };
    assert_eq!(step_from_action(&save, &duplicated, &[]), None);
    let missing = Action {
        target: ElementRef {
            snapshot: 1,
            id: 99,
        },
        operation: Operation::Invoke,
    };
    assert_eq!(step_from_action(&missing, &editor(), &[]), None);
    assert_eq!(postcondition(&editor(), &editor()), None);
}

#[test]
fn replayer_resolves_anchors_in_a_new_snapshot_without_guessing() {
    let moved = snapshot(
        5,
        &[(40, Role::Button, "&Save"), (41, Role::Edit, "Message:")],
    );
    let parameters = [("text", "Hello")];
    let replayer = AnchorReplayer;
    let skill = note_skill();

    assert_eq!(
        replayer.resolve_step(&skill.steps[0], &moved, &parameters),
        ReplayResolution::Action(Action {
            target: ElementRef {
                snapshot: 5,
                id: 41
            },
            operation: Operation::SetValue("Hello".into()),
        }),
    );
    assert_eq!(
        replayer.resolve_step(&skill.steps[1], &moved, &parameters),
        ReplayResolution::Action(Action {
            target: ElementRef {
                snapshot: 5,
                id: 40
            },
            operation: Operation::Invoke,
        }),
    );
    assert_eq!(
        replayer.resolve_step(&skill.steps[2], &moved, &parameters),
        ReplayResolution::Check(false),
    );
    assert_eq!(
        replayer.resolve_step(&skill.steps[0], &moved, &[]),
        ReplayResolution::Unresolved,
    );
    assert_eq!(
        replayer.resolve_step(&skill.steps[0], &moved, &[("text", "a"), ("text", "b")]),
        ReplayResolution::Unresolved,
    );

    let mut duplicated = moved.clone();
    duplicated
        .elements
        .push(element(5, 42, Role::Button, "Save"));
    assert_eq!(
        replayer.resolve_step(&skill.steps[1], &duplicated, &parameters),
        ReplayResolution::Unresolved,
    );
    let mut unavailable = moved;
    unavailable.quality = TreeQuality::Unavailable;
    assert_eq!(
        replayer.resolve_step(&skill.steps[2], &unavailable, &parameters),
        ReplayResolution::Unresolved,
    );
}

#[test]
fn engine_replays_a_saved_skill_end_to_end_with_verification() {
    let (outcome, executed) = replay(editor(), saved(), &note_skill(), &[("text", "Call Sam")]);
    assert_eq!(outcome, SkillOutcome::Completed);
    assert_eq!(
        executed,
        vec![
            Action {
                target: ElementRef { snapshot: 1, id: 1 },
                operation: Operation::SetValue("Call Sam".into()),
            },
            Action {
                target: ElementRef { snapshot: 1, id: 2 },
                operation: Operation::Invoke,
            },
        ],
    );
}

#[test]
fn engine_stops_replay_on_failed_postcondition_missing_parameter_or_risky_step() {
    let (outcome, executed) = replay(editor(), editor(), &note_skill(), &[("text", "x")]);
    assert_eq!(
        outcome,
        SkillOutcome::Stopped {
            step: 2,
            reason: SkillStop::PostconditionFailed
        }
    );
    assert_eq!(executed.len(), 2);

    let (outcome, executed) = replay(editor(), saved(), &note_skill(), &[]);
    assert_eq!(
        outcome,
        SkillOutcome::Stopped {
            step: 0,
            reason: SkillStop::Unresolved
        }
    );
    assert!(executed.is_empty());

    let discard = Skill {
        name: "discard".into(),
        steps: vec![SkillStep::Act {
            anchor: anchor(Role::Button, "Discard"),
            operation: Operation::Invoke,
        }],
    };
    let (outcome, executed) = replay(editor(), saved(), &discard, &[]);
    assert_eq!(
        outcome,
        SkillOutcome::Stopped {
            step: 0,
            reason: SkillStop::NeedsConfirmation(Impact::Delete)
        }
    );
    assert!(executed.is_empty());
}

#[test]
fn skills_round_trip_through_text_and_file_storage() {
    let mut tricky = note_skill();
    tricky.name = "tab\there\nnew \\ line".into();
    tricky.steps.push(SkillStep::Act {
        anchor: anchor(Role::Checkbox, "Wrap\tlines"),
        operation: Operation::Toggle,
    });
    tricky.steps.push(SkillStep::Act {
        anchor: anchor(Role::Other, "List"),
        operation: Operation::Scroll { lines: -4 },
    });
    tricky.steps.push(SkillStep::Act {
        anchor: anchor(Role::Edit, "Body"),
        operation: Operation::SetValue("a\\tb\r\n".into()),
    });
    tricky.steps.push(SkillStep::Act {
        anchor: anchor(Role::Other, "Item"),
        operation: Operation::Select,
    });
    let skills = vec![note_skill(), tricky];
    assert_eq!(decode_skills(&encode_skills(&skills)), Ok(skills.clone()));
    assert!(decode_skills("not a skill file").is_err());
    assert!(decode_skills("howlpc-skills 1\ncheck\tbutton\tSave").is_err());
    assert!(decode_skills("howlpc-skills 1\nskill\tx\nact\twindow\tSave\tinvoke").is_err());

    let dir = std::env::temp_dir().join(format!("howlpc-skills-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("skills.txt");
    let _ = std::fs::remove_file(&path);

    let mut store = FileSkills::open(&path).unwrap();
    assert_eq!(store.find("save note"), None);
    for skill in &skills {
        store.save(skill.clone());
    }
    assert!(store.take_write_error().is_none());

    let reopened = FileSkills::open(&path).unwrap();
    for skill in &skills {
        assert_eq!(reopened.find(&skill.name), Some(skill));
    }

    let mut first = FileSkills::open(&path).unwrap();
    let mut second = FileSkills::open(&path).unwrap();
    let mut extra = note_skill();
    extra.name = "from first".into();
    first.save(extra.clone());
    extra.name = "from second".into();
    second.save(extra);
    let merged = FileSkills::open(&path).unwrap();
    assert!(merged.find("from first").is_some());
    assert!(merged.find("from second").is_some());
    assert_eq!(merged.find("save note"), Some(&skills[0]));

    std::fs::write(&path, "corrupt").unwrap();
    second.save(note_skill());
    assert!(second.take_write_error().is_some());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "corrupt");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rerecording_an_old_skill_without_a_write_replaces_it() {
    use howlpc::skills::TaskStore;

    let dir = std::env::temp_dir().join(format!("howlpc-rerecord-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("skills.txt");
    std::fs::write(
        &path,
        "howlpc-skills 2\ntask\tfill form\ncontrol\troutine\tedit\tName\tset\tAda\n",
    )
    .unwrap();
    let mut store = FileSkills::open(&path).unwrap();
    assert!(store.needs_saving_again("fill form"));
    let rerecorded = Skill {
        name: "fill form".into(),
        steps: vec![SkillStep::CheckPresent(anchor(Role::Button, "Save"))],
    };
    store.save(rerecorded.clone());
    assert!(
        store.take_write_error().is_none(),
        "the re-recorded skill is written"
    );
    assert_eq!(store.find("fill form"), Some(&rerecorded));
    let reopened = FileSkills::open(&path).unwrap();
    assert_eq!(reopened.find("fill form"), Some(&rerecorded));
    assert!(!reopened.needs_saving_again("fill form"));
    std::fs::remove_dir_all(&dir).unwrap();
}
