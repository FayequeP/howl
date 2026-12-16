use std::{
    fs, io,
    path::{Path, PathBuf},
};

use howlpc::{
    brain::models::{ModelSettings, SettingsFile, privacy_notice},
    voice::{
        mic_check::{MicStatus, SPEECH_LEVEL_THRESHOLD},
        setup::{DownloadProgress, SetupError, VoiceInstallStatus},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    Welcome = 0,
    TryIt = 1,
    QuickGuide = 2,
    Models = 3,
    VoiceModel = 4,
    MicCheck = 5,
    TryVoice = 6,
}

/// Where a step's controls go, in the wizard's 96-DPI client coordinates
/// (left, top, width, height).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepLayout {
    pub body: [i32; 4],
    pub status: [i32; 4],
    pub primary: [i32; 4],
}

/// The wolf art beside the badge and heading on every step.
pub const WOLF_ART: [i32; 4] = [472, 12, 64, 64];
pub const BADGE: [i32; 4] = [24, 16, 440, 20];
pub const HEADING: [i32; 4] = [24, 38, 440, 34];
pub const WOLF_ART_FILE: &str = "app-icon.ico";

impl WizardStep {
    pub const ALL: [Self; 7] = [
        Self::Welcome,
        Self::TryIt,
        Self::QuickGuide,
        Self::Models,
        Self::VoiceModel,
        Self::MicCheck,
        Self::TryVoice,
    ];

    pub fn from_one_based(step: usize) -> Option<Self> {
        step.checked_sub(1)
            .and_then(|index| Self::ALL.get(index))
            .copied()
    }

    /// The step's number as the badge shows it, counting from 1.
    pub fn number(self) -> usize {
        self as usize + 1
    }

    pub fn next(self) -> Option<Self> {
        Self::ALL.get(self as usize + 1).copied()
    }

    pub fn prev(self) -> Option<Self> {
        (self as usize).checked_sub(1).map(|index| Self::ALL[index])
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Welcome => "Step 1 of 7 · Welcome",
            Self::TryIt => "Step 2 of 7 · Try it",
            Self::QuickGuide => "Step 3 of 7 · Safety",
            Self::Models => "Step 4 of 7 · AI models",
            Self::VoiceModel => "Step 5 of 7 · Offline voice setup",
            Self::MicCheck => "Step 6 of 7 · Microphone check",
            Self::TryVoice => "Step 7 of 7 · First spoken task",
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            Self::Welcome => "Meet the Howl wolf",
            Self::TryIt => "Try it now",
            Self::QuickGuide => "You stay in control",
            Self::Models => "AI models (optional)",
            Self::VoiceModel => "Set up offline voice",
            Self::MicCheck => "Check your microphone",
            Self::TryVoice => "Try your first spoken task",
        }
    }

    pub fn body(self) -> &'static str {
        match self {
            Self::Welcome => concat!(
                "Tell the wolf what to do in the app you are using. ",
                "It finds the button or box, outlines it, and does it for you.\r\n\r\n",
                "Howl is free and runs on this PC. ",
                "It goes online only when you sign in to or switch on a cloud model, ",
                "and for downloads you agree to."
            ),
            Self::TryIt => concat!(
                "1. Open Notepad.\r\n",
                "2. Press Ctrl+Alt+Space and type: click File\r\n",
                "3. Press Enter. The wolf outlines the File menu for one second, then opens it.\r\n\r\n",
                "Once voice is set up, hold Ctrl+Alt+Space and say it instead."
            ),
            Self::QuickGuide => concat!(
                "Before each action the wolf outlines the control for one second. ",
                "Press Esc twice to stop it before it acts.\r\n\r\n",
                "It asks first for Send, Delete, Pay, Install or permission controls, ",
                "and before it clicks, ticks or selects any button that only agrees, ",
                "such as OK, Yes, Continue, Confirm, Next or Apply, in a window that mentions one. ",
                "It refuses admin prompts.\r\n\r\n",
                "It says Done only when it sees the change happen."
            ),
            Self::Models => concat!(
                "Howl works without any AI model, using its built-in rules. ",
                "Models are off until you turn one on, anytime from the tray menu: Models..."
            ),
            Self::VoiceModel => concat!(
                "Howl listens to your voice offline on this PC — free, no account, and no GPU required.\r\n\r\n",
                "One-time download: ~54 MB. ",
                "Audio stays on your PC and is never uploaded."
            ),
            Self::MicCheck => concat!(
                "Howl uses your default Windows microphone when you talk. ",
                "Audio stays in memory and is never saved to disk.\r\n\r\n",
                "We check that Windows sees your microphone and that it picks up your voice clearly."
            ),
            Self::TryVoice => concat!(
                "Practice safely — this uses Howl's built-in simulation and will not change anything on your desktop.\r\n\r\n",
                "Click Start listening, say \"click save\", then click Stop && run."
            ),
        }
    }

    pub fn next_button_label(self) -> &'static str {
        match self {
            Self::TryVoice => "&Finish",
            _ => "&Next",
        }
    }

    pub fn layout(self) -> StepLayout {
        match self {
            Self::Welcome | Self::TryIt | Self::QuickGuide => StepLayout {
                body: [24, 80, 512, 190],
                status: [24, 274, 512, 64],
                primary: [24, 206, 150, 30],
            },
            Self::Models => StepLayout {
                body: [24, 80, 512, 62],
                status: [24, 150, 512, 190],
                primary: [118, 348, 200, 30],
            },
            Self::VoiceModel | Self::MicCheck | Self::TryVoice => StepLayout {
                body: [24, 80, 512, 118],
                status: [24, 274, 512, 64],
                primary: [
                    24,
                    206,
                    if self == Self::VoiceModel { 256 } else { 150 },
                    30,
                ],
            },
        }
    }
}

/// The saved model choice; `None` when the settings file cannot be read, which
/// counts as off.
pub fn saved_models() -> Option<ModelSettings> {
    SettingsFile::default_location().map_or(Some(ModelSettings::Off), |file| file.load().ok())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MicTestOutcome {
    NotRun,
    Running { level: u8, peak: u8 },
    Passed { peak: u8 },
    NoSound,
    Error(MicStatus),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceDownloadState {
    Idle,
    Downloading(DownloadProgress),
    Failed(SetupError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PracticeState {
    Idle,
    Starting,
    Listening { partial: String },
    Succeeded { transcript: String },
    Unmatched { transcript: String },
    Error(String),
}

pub struct WizardState {
    pub step: WizardStep,
    pub voice_status: VoiceInstallStatus,
    pub download: VoiceDownloadState,
    pub mic_status: MicStatus,
    pub mic_test: MicTestOutcome,
    pub practice: PracticeState,
    /// The saved model choice, read when the wizard opens. `None` when unreadable.
    pub models: Option<ModelSettings>,
}

impl WizardState {
    pub fn new(voice_status: VoiceInstallStatus, mic_status: MicStatus) -> Self {
        Self {
            step: WizardStep::Welcome,
            voice_status,
            download: VoiceDownloadState::Idle,
            mic_status,
            mic_test: MicTestOutcome::NotRun,
            practice: PracticeState::Idle,
            models: Some(ModelSettings::Off),
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.download, VoiceDownloadState::Downloading(_))
            || matches!(self.mic_test, MicTestOutcome::Running { .. })
            || matches!(
                self.practice,
                PracticeState::Starting | PracticeState::Listening { .. }
            )
    }

    pub fn voice_ready(&self) -> bool {
        matches!(self.voice_status, VoiceInstallStatus::Ready(_))
    }

    pub fn primary_button_label(&self) -> Option<&'static str> {
        match self.step {
            WizardStep::VoiceModel => Some(match (&self.download, &self.voice_status) {
                (VoiceDownloadState::Downloading(_), _) => "Downloading...",
                (_, VoiceInstallStatus::Ready(_)) => "&Reinstall voice model",
                _ => "&Download free voice model (~54 MB)",
            }),
            WizardStep::MicCheck => Some(match self.mic_test {
                MicTestOutcome::Running { .. } => "&Stop mic test",
                _ => "&Test microphone",
            }),
            WizardStep::Welcome
            | WizardStep::TryIt
            | WizardStep::QuickGuide
            | WizardStep::Models => None,
            WizardStep::TryVoice => Some(match self.practice {
                PracticeState::Starting => "&Cancel",
                PracticeState::Listening { .. } => "&Stop && run",
                _ => "&Start listening",
            }),
        }
    }

    pub fn primary_button_enabled(&self) -> bool {
        match self.step {
            WizardStep::VoiceModel => !matches!(self.download, VoiceDownloadState::Downloading(_)),
            WizardStep::MicCheck => {
                self.mic_status.is_ready()
                    || matches!(self.mic_test, MicTestOutcome::Running { .. })
            }
            WizardStep::Welcome
            | WizardStep::TryIt
            | WizardStep::QuickGuide
            | WizardStep::Models => false,
            WizardStep::TryVoice => {
                (self.voice_ready() && self.mic_status.is_ready())
                    || matches!(
                        self.practice,
                        PracticeState::Starting | PracticeState::Listening { .. }
                    )
            }
        }
    }

    pub fn secondary_button_label(&self) -> Option<&'static str> {
        match self.step {
            WizardStep::MicCheck => Some("&Check again"),
            _ => None,
        }
    }

    pub fn settings_button_label(&self) -> Option<&'static str> {
        match self.step {
            WizardStep::MicCheck => self.mic_status.settings_button_label(),
            _ => None,
        }
    }

    pub fn progress_percent(&self) -> Option<u8> {
        match self.step {
            WizardStep::VoiceModel => match &self.download {
                VoiceDownloadState::Downloading(progress) => Some(progress.percent),
                VoiceDownloadState::Idle if self.voice_ready() => Some(100),
                _ => None,
            },
            WizardStep::MicCheck => match self.mic_test {
                MicTestOutcome::Running { level, .. } => Some(level),
                MicTestOutcome::Passed { peak } => Some(peak),
                MicTestOutcome::NoSound => Some(0),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn status_text(&self) -> String {
        match self.step {
            WizardStep::VoiceModel => match &self.download {
                VoiceDownloadState::Downloading(progress) => {
                    format!("{} ({}%): {}", progress.stage, progress.percent, progress.detail)
                }
                VoiceDownloadState::Failed(err) => {
                    format!("{}: {} {}", err.title(), err.message(), err.recovery_hint())
                }
                VoiceDownloadState::Idle => match &self.voice_status {
                    VoiceInstallStatus::Ready(_) => {
                        "Ready: offline voice engine and English speech model are installed. Click Next to check your microphone.".into()
                    }
                    VoiceInstallStatus::NotInstalled => {
                        "Not installed yet. Click Download for free offline voice.".into()
                    }
                    VoiceInstallStatus::Incomplete(reason) => {
                        format!("{reason} Click Download to repair it.")
                    }
                    VoiceInstallStatus::NonAsciiPath(path) => {
                        let err = SetupError::NonAsciiPath(path.clone());
                        format!("{}: {} {}", err.title(), err.message(), err.recovery_hint())
                    }
                },
            },
            WizardStep::MicCheck => match &self.mic_test {
                MicTestOutcome::Running { peak, .. } => {
                    if *peak >= SPEECH_LEVEL_THRESHOLD {
                        "Listening... We hear your voice! You can click Stop or wait a moment."
                            .into()
                    } else {
                        "Listening... Say a few words normally (for example, \"click save\")."
                            .into()
                    }
                }
                MicTestOutcome::Passed { .. } => {
                    "Microphone works! Howl heard you clearly. Click Next to continue.".into()
                }
                MicTestOutcome::NoSound => {
                    "No sound was detected. Make sure your microphone isn't muted or turned down, then click Test microphone again.".into()
                }
                MicTestOutcome::Error(status) => {
                    format!("{} {}", status.summary(), status.recovery_hint())
                }
                MicTestOutcome::NotRun => {
                    format!(
                        "{} {}",
                        self.mic_status.summary(),
                        self.mic_status.recovery_hint()
                    )
                }
            },
            WizardStep::Welcome => {
                "Click Next to try it. You can reopen this guide anytime from the Howl tray menu."
                    .into()
            }
            WizardStep::TryIt => {
                "In any app, the name of a button or menu you can see works the same way.".into()
            }
            WizardStep::QuickGuide => {
                "Tip: you can reopen this guide or set up voice anytime from the Howl tray menu."
                    .into()
            }
            WizardStep::Models => match &self.models {
                Some(settings) => {
                    format!("Now: {}. {}", settings.label(), privacy_notice(settings))
                }
                None => format!(
                    "Model settings could not be read, so models are off. {}",
                    privacy_notice(&ModelSettings::Off)
                ),
            },
            WizardStep::TryVoice => match &self.practice {
                PracticeState::Idle => {
                    if !self.voice_ready() {
                        format!(
                            "Offline voice model is not installed yet. Go Back to Step {} to download it before practicing.",
                            WizardStep::VoiceModel.number()
                        )
                    } else if !self.mic_status.is_ready() {
                        format!(
                            "{} Go Back to Step {} to fix your microphone before practicing.",
                            self.mic_status.summary(),
                            WizardStep::MicCheck.number()
                        )
                    } else {
                        "Ready to listen. Click Start listening, say \"click save\", then click Stop & run.".into()
                    }
                }
                PracticeState::Starting => {
                    "Starting voice engine and microphone... Wait for Listening before speaking."
                        .into()
                }
                PracticeState::Listening { partial } => {
                    if partial.is_empty() {
                        "Listening... Say \"click save\", then click Stop & run.".into()
                    } else {
                        format!("Listening... Hearing: \"{partial}\"")
                    }
                }
                PracticeState::Succeeded { transcript } => {
                    format!("Heard \"{transcript}\" -> Verified! You're ready to use Howl. Click Finish, then hold Ctrl+Alt+Space anytime to talk.")
                }
                PracticeState::Unmatched { transcript } => {
                    format!("Heard \"{transcript}\", which did not match a demo button. Try saying \"click save\" clearly.")
                }
                PracticeState::Error(message) => message.clone(),
            },
        }
    }

    pub fn go_next(&mut self) -> bool {
        if let Some(next) = self.step.next() {
            self.step = next;
            true
        } else {
            false
        }
    }

    pub fn go_back(&mut self) -> bool {
        if let Some(prev) = self.step.prev() {
            self.step = prev;
            true
        } else {
            false
        }
    }
}

pub fn first_run_marker_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|root| {
        PathBuf::from(root)
            .join("HowlPC")
            .join("first-run-complete")
    })
}

pub fn is_first_run(marker: Option<&Path>) -> bool {
    marker.is_some_and(|path| !path.is_file())
}

pub fn mark_first_run_complete(marker: &Path) -> io::Result<()> {
    if let Some(parent) = marker.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(marker, "v1\n")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchOptions {
    pub open_setup: bool,
    pub setup_step: Option<WizardStep>,
}

pub fn parse_tray_args<I, S>(args: I) -> LaunchOptions
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let items: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let mut open_setup = false;
    let mut setup_step = None;
    let mut i = 0;
    while i < items.len() {
        match items[i].as_str() {
            "--setup" | "--first-run" => {
                open_setup = true;
                i += 1;
            }
            "--setup-step" => {
                open_setup = true;
                if let Some(val) = items.get(i + 1)
                    && let Ok(num) = val.parse::<usize>()
                {
                    setup_step = WizardStep::from_one_based(num);
                    i += 2;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    LaunchOptions {
        open_setup,
        setup_step,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::voice::setup::VoicePaths;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn walks_all_seven_wizard_steps_forward_and_back() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        assert_eq!(state.step, WizardStep::Welcome);
        assert!(!state.go_back());
        for expected in &WizardStep::ALL[1..] {
            assert!(state.go_next());
            assert_eq!(state.step, *expected);
        }
        assert_eq!(state.step, WizardStep::TryVoice);
        assert!(!state.go_next());
        assert_eq!(state.step.next_button_label(), "&Finish");
        assert!(state.go_back());
        assert_eq!(state.step, WizardStep::MicCheck);
        for (index, step) in WizardStep::ALL.into_iter().enumerate() {
            assert_eq!(WizardStep::from_one_based(index + 1), Some(step));
            assert_eq!(step.number(), index + 1);
            assert!(
                step.badge()
                    .starts_with(&format!("Step {} of 7", index + 1))
            );
        }
        assert_eq!(WizardStep::from_one_based(0), None);
        assert_eq!(WizardStep::from_one_based(8), None);
    }

    #[test]
    fn surfaces_clear_errors_and_settings_actions_for_missing_or_blocked_mic() {
        let mut state = WizardState::new(
            VoiceInstallStatus::NotInstalled,
            MicStatus::PermissionDenied,
        );
        state.step = WizardStep::MicCheck;
        assert!(!state.primary_button_enabled());
        assert_eq!(state.settings_button_label(), Some("Open Mic privacy"));
        assert!(state.status_text().contains("blocking microphone access"));

        state.mic_status = MicStatus::Ready {
            device_name: "Built-in Mic".into(),
            device_count: 1,
        };
        assert!(state.primary_button_enabled());
        assert_eq!(state.settings_button_label(), None);
        assert!(state.status_text().contains("Built-in Mic"));
    }

    #[test]
    fn enables_voice_practice_only_when_both_model_and_mic_are_ready() {
        let ready_voice = VoiceInstallStatus::Ready(VoicePaths {
            dll: PathBuf::from("C:\\voice\\libvosk.dll"),
            model: PathBuf::from("C:\\voice\\model"),
        });
        let ready_mic = MicStatus::Ready {
            device_name: "USB Mic".into(),
            device_count: 1,
        };

        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, ready_mic.clone());
        state.step = WizardStep::TryVoice;
        assert!(!state.primary_button_enabled());
        assert!(state.status_text().contains("not installed yet"));

        state.voice_status = ready_voice;
        assert!(state.primary_button_enabled());
        assert!(state.status_text().contains("Ready to listen"));
        assert_eq!(state.secondary_button_label(), None);
    }

    #[test]
    fn the_guide_promises_only_what_the_safety_rules_do() {
        let guide = WizardStep::QuickGuide.body().to_lowercase();
        assert!(!guide.contains("always"), "{guide}");
        assert!(
            guide.contains("clicks, ticks or selects any button that only agrees"),
            "{guide}"
        );
        assert!(guide.contains("one second"), "{guide}");
    }

    /// The safety page and the safety check agree: every button it names only agrees,
    /// and every agreeing button, clicked, ticked or selected, asks like a delete in a
    /// window that mentions one and does not ask with nothing risky in its window.
    #[test]
    fn the_buttons_the_guide_names_ask_in_a_window_that_mentions_a_risk() {
        use howlpc::{
            actions::contract::{Action, Operation},
            safety::{
                AGREEING, assess_resolved_target,
                contract::{Impact, Proposal},
            },
            uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
        };
        let guide = WizardStep::QuickGuide.body();
        assert!(guide.contains("clicks, ticks or selects"), "{guide}");
        let named = guide
            .split("such as ")
            .nth(1)
            .and_then(|rest| rest.split(", in a window").next())
            .expect(guide);
        let buttons: Vec<String> = named
            .split([',', ' '])
            .filter(|word| !word.is_empty() && *word != "or")
            .map(str::to_lowercase)
            .collect();
        assert_eq!(buttons.len(), 6, "{named}");
        for button in &buttons {
            assert!(AGREEING.contains(&button.as_str()), "{button}");
        }

        let impact = |message: &str, button: &str, operation: Operation| {
            let snapshot = Snapshot {
                version: 7,
                quality: TreeQuality::Usable,
                elements: [(Role::Other, message), (Role::Button, button)]
                    .iter()
                    .enumerate()
                    .map(|(id, &(role, name))| Element {
                        reference: ElementRef {
                            snapshot: 7,
                            id: id as u64,
                        },
                        role,
                        name: name.to_string(),
                    })
                    .collect(),
            };
            let proposal = Proposal {
                action: Action {
                    target: snapshot.elements[1].reference,
                    operation,
                },
                impact: Impact::Routine,
            };
            assess_resolved_target(&snapshot, proposal, false)
                .unwrap()
                .0
                .impact
        };
        for &button in AGREEING {
            for operation in [Operation::Invoke, Operation::Toggle, Operation::Select] {
                assert_eq!(
                    impact("This item will be permanently deleted.", button, operation),
                    Impact::Delete,
                    "{button}"
                );
            }
            assert_eq!(
                impact("The report was saved.", button, Operation::Invoke),
                Impact::Routine,
                "{button}"
            );
        }
    }

    #[test]
    fn the_first_steps_introduce_the_wolf_and_a_typed_try_it() {
        let welcome = WizardStep::Welcome.body();
        assert!(welcome.contains("wolf"), "{welcome}");
        assert!(!welcome.contains("Nothing leaves"), "{welcome}");
        assert!(
            welcome.contains("online only when you sign in to or switch on a cloud model"),
            "{welcome}"
        );
        assert!(welcome.contains("downloads you agree to"), "{welcome}");
        let try_it = WizardStep::TryIt.body();
        assert!(
            try_it.contains("Press Ctrl+Alt+Space and type: click File"),
            "{try_it}"
        );
        assert!(try_it.contains("one second"), "{try_it}");
        let state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        for step in WizardStep::ALL {
            for text in [step.heading(), step.body()] {
                assert!(!text.to_lowercase().contains("fallback"), "{text:?}");
            }
        }
        assert_eq!(state.primary_button_label(), None);
    }

    #[test]
    fn practice_points_back_to_the_voice_and_microphone_steps_by_their_numbers() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        state.step = WizardStep::TryVoice;
        let voice = format!("Step {}", WizardStep::VoiceModel.number());
        assert!(WizardStep::VoiceModel.badge().starts_with(&voice));
        assert!(
            state
                .status_text()
                .contains(&format!("Go Back to {voice} "))
        );

        state.voice_status = VoiceInstallStatus::Ready(howlpc::voice::setup::VoicePaths {
            dll: PathBuf::from("C:\\voice\\libvosk.dll"),
            model: PathBuf::from("C:\\voice\\model"),
        });
        let mic = format!("Step {}", WizardStep::MicCheck.number());
        assert!(WizardStep::MicCheck.badge().starts_with(&mic));
        assert!(state.status_text().contains(&format!("Go Back to {mic} ")));
        assert_eq!((voice.as_str(), mic.as_str()), ("Step 5", "Step 6"));
    }

    #[test]
    fn the_models_step_is_off_by_default_and_shows_the_privacy_notice() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        state.step = WizardStep::Models;
        assert_eq!(state.models, Some(ModelSettings::Off));
        assert_eq!(
            state.status_text(),
            format!("Now: Off. {}", privacy_notice(&ModelSettings::Off))
        );
        assert_eq!(state.primary_button_label(), None);
        assert!(!state.primary_button_enabled());
        let body = WizardStep::Models.body().to_lowercase();
        assert!(body.contains("tray menu: models..."), "{body}");
        assert!(!body.contains("provider settings"), "{body}");

        let anthropic = ModelSettings::Anthropic {
            model: "claude-model".into(),
        };
        state.models = Some(anthropic.clone());
        assert!(state.status_text().ends_with(&privacy_notice(&anthropic)));

        state.models = None;
        assert!(state.status_text().contains("models are off"));
        assert!(
            state
                .status_text()
                .ends_with(&privacy_notice(&ModelSettings::Off))
        );
    }

    /// Lines a label of `width` px needs for `text` in the 15 px wizard font. Segoe UI
    /// averages about 7 px a character at that size; 7.5 px leaves room for capitals.
    fn wrapped_lines(text: &str, width: i32) -> usize {
        let per_line = (width as f32 / 7.5) as usize;
        text.split("\r\n")
            .map(|paragraph| {
                let mut lines = 1;
                let mut used = 0;
                for word in paragraph.split(' ') {
                    let len = word.chars().count();
                    if used > 0 && used + 1 + len > per_line {
                        lines += 1;
                        used = len;
                    } else {
                        used += len + usize::from(used > 0);
                    }
                }
                lines
            })
            .sum()
    }

    fn fits(text: &str, [_, _, width, height]: [i32; 4]) -> bool {
        const LINE_HEIGHT: usize = 20;
        wrapped_lines(text, width) * LINE_HEIGHT <= height as usize
    }

    #[test]
    fn every_step_text_fits_its_label_without_clipping() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        for step in WizardStep::ALL {
            state.step = step;
            let layout = step.layout();
            assert!(fits(step.body(), layout.body), "{step:?} body");
            assert!(fits(&state.status_text(), layout.status), "{step:?} status");
            assert!(fits(step.badge(), BADGE), "{step:?} badge");
            let [x, y, w, h] = layout.body;
            let [_, status_y, _, _] = layout.status;
            assert!(y + h <= status_y || step == WizardStep::Models, "{step:?}");
            assert!(x + w <= WOLF_ART[0] + WOLF_ART[2]);
        }
        state.step = WizardStep::Models;
        for settings in [
            ModelSettings::Off,
            ModelSettings::Local {
                url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen3.5-4b".into(),
            },
            ModelSettings::OpenAiCompatible {
                base_url: "https://openrouter.ai/api/v1".into(),
                model: "a-long-provider/model-name-v2".into(),
            },
            ModelSettings::Anthropic {
                model: "claude-sonnet-4-5".into(),
            },
            ModelSettings::ChatGpt {
                account: "account".into(),
                model: "gpt-5".into(),
            },
        ] {
            state.models = Some(settings.clone());
            assert!(
                fits(&state.status_text(), state.step.layout().status),
                "{settings:?}: {} lines",
                wrapped_lines(&state.status_text(), 512)
            );
        }
        let [_, body_y, _, body_h] = WizardStep::Models.layout().body;
        let [_, status_y, _, status_h] = WizardStep::Models.layout().status;
        assert!(body_y + body_h <= status_y);
        assert!(status_y + status_h <= WizardStep::Models.layout().primary[1]);
    }

    #[test]
    fn tracks_first_run_marker_file_and_cli_flags() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "howlpc-first-run-test-{}-{nanos}",
            std::process::id()
        ));
        let marker = dir.join("first-run-complete");
        assert!(is_first_run(Some(&marker)));
        mark_first_run_complete(&marker).unwrap();
        assert!(!is_first_run(Some(&marker)));
        fs::remove_dir_all(&dir).unwrap();

        let opts = parse_tray_args(["--setup-step", "3"]);
        assert!(opts.open_setup);
        assert_eq!(opts.setup_step, Some(WizardStep::QuickGuide));
    }
}
