use std::time::Duration;
use zipline::{
    actions::contract::{Action, ActionError, ActionExecutor, Operation, Route},
    brain::{
        DisabledBrain,
        contract::{Brain, BrainMode, DecisionContext},
    },
    browser::{
        NoBrowser,
        contract::{Browser, BrowserDriver, BrowserUnavailable},
    },
    ocr::{
        NoOcr,
        contract::{OcrReader, OcrUnavailable, Region},
    },
    overlay::{
        NoOverlay,
        contract::{Hint, HintKind, Overlay, TargetRect},
    },
    skills::{
        MemorySkills, NoRecorder, NoReplay,
        contract::{
            Anchor, RecordingUnavailable, ReplayResolution, Skill, SkillRecorder, SkillReplayer,
            SkillStep, SkillStore,
        },
    },
    uia::contract::{ElementRef, Role, TreeQuality, UiEvents, UiReader},
    voice::{
        NoVoice,
        contract::{VoiceInput, VoiceUnavailable},
    },
};

#[test]
fn optional_adapters_are_disabled_without_configuration() {
    let mut browser = NoBrowser::default();
    assert_eq!(
        browser.connect_agent_profile(Browser::Edge),
        Err(BrowserUnavailable)
    );
    assert_eq!(browser.snapshot().quality, TreeQuality::Unavailable);
    assert_eq!(browser.next_event(Duration::ZERO), None);
    assert_eq!(
        browser.execute(
            &Action {
                target: ElementRef { snapshot: 0, id: 0 },
                operation: Operation::Invoke
            },
            Route::BackgroundOnly,
        ),
        Err(ActionError::Unavailable),
    );

    let mut brain = DisabledBrain;
    assert_eq!(brain.mode(), BrainMode::Disabled);
    assert_eq!(
        brain.suggest(DecisionContext {
            command: "click save",
            changed_elements: &[]
        }),
        None,
    );

    assert_eq!(
        NoOcr.read_region(Region {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }),
        Err(OcrUnavailable),
    );
    assert_eq!(NoVoice.press_to_talk(), Err(VoiceUnavailable));
    assert_eq!(NoVoice.poll_partial(), Err(VoiceUnavailable));
    assert_eq!(NoVoice.release_and_transcribe(), Err(VoiceUnavailable));

    let mut overlay = NoOverlay;
    overlay.show(Hint {
        kind: HintKind::Progress,
        text: "Checking",
    });
    overlay.show_target(
        Hint {
            kind: HintKind::Progress,
            text: "Checking a target",
        },
        TargetRect {
            left: 10,
            top: 10,
            right: 50,
            bottom: 30,
        },
    );
    overlay.hide();
}

#[test]
fn skill_store_keeps_typed_steps_without_recording_or_running_them() {
    let step = SkillStep::CheckPresent(Anchor {
        role: Role::Button,
        name: "Save".into(),
    });
    let skill = Skill {
        name: "save".into(),
        steps: vec![step.clone()],
    };

    let mut store = MemorySkills::default();
    assert_eq!(store.find("save"), None);
    store.save(skill.clone());
    assert_eq!(store.find("save"), Some(&skill));

    assert_eq!(NoRecorder.start("save"), Err(RecordingUnavailable));
    assert_eq!(NoRecorder.capture(step.clone()), Err(RecordingUnavailable));
    assert_eq!(NoRecorder.finish(), Err(RecordingUnavailable));
    assert_eq!(
        NoReplay.resolve_step(&step, &NoBrowser::default().snapshot(), &[]),
        ReplayResolution::Unresolved,
    );
}
