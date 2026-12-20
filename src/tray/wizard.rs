use std::{
    fs, io,
    path::{Path, PathBuf},
};

use howlpc::{
    brain::models::{ModelSettings, SettingsFile, privacy_notice},
    core::contract::StepOutcome,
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

/// The line the Try it demo types into its scratch note.
pub const DEMO_LINE: &str = "Hello from Howl";
/// What the Try it demo asks Howl's built-in rules to do in the scratch note.
pub const DEMO_INSTRUCTION: &str = "type Hello from Howl";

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
                "See Howl act in a scratch note it opens itself, ",
                "with no AI model and no download.\r\n",
                "Click Run demo, then Go on the Stop bar: Howl types one line into the note ",
                "with its built-in rules. Nothing else changes, ",
                "and the note closes when you leave this step."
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
            Self::Welcome | Self::QuickGuide => StepLayout {
                body: [24, 80, 512, 190],
                status: [24, 274, 512, 64],
                primary: [24, 206, 150, 30],
            },
            Self::Models => StepLayout {
                body: [24, 80, 512, 62],
                status: [24, 150, 512, 190],
                primary: [118, 348, 200, 30],
            },
            Self::TryIt | Self::VoiceModel | Self::MicCheck | Self::TryVoice => StepLayout {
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

/// Where the Try it demo's note of `width` by `height` goes, as its top-left corner:
/// beside the `wizard` with a `gap`, on the right when that fits the `work` area, else
/// on the left, and otherwise as far right as the work area allows. Rectangles are
/// left, top, right, bottom.
pub fn note_position(
    wizard: [i32; 4],
    (width, height): (i32, i32),
    work: [i32; 4],
    gap: i32,
) -> (i32, i32) {
    let [left, top, right, _] = wizard;
    let [work_left, work_top, work_right, work_bottom] = work;
    let x = if right + gap + width <= work_right {
        right + gap
    } else if left - gap - width >= work_left {
        left - gap - width
    } else {
        work_right - width
    };
    let y = top.min(work_bottom - height).max(work_top);
    (x.min(work_right - width).max(work_left), y)
}

/// Where the Try it demo's note goes on a desktop whose displays have `work_areas`, the
/// primary display's first: beside the `wizard` (see [`note_position`]) in the work area
/// of the display it is on, as Windows picks a window's display (the one it overlaps
/// most, else the nearest), or at the primary's top left without a wizard.
pub fn note_origin(
    wizard: Option<[i32; 4]>,
    size: (i32, i32),
    work_areas: &[[i32; 4]],
    gap: i32,
) -> Option<(i32, i32)> {
    let primary = *work_areas.first()?;
    let Some(wizard) = wizard else {
        let [left, top, ..] = primary;
        return Some(note_position([left, top, left, top], size, primary, gap));
    };
    let [left, top, right, bottom] = wizard;
    let closeness = |&[l, t, r, b]: &[i32; 4]| {
        let overlap = i64::from((right.min(r) - left.max(l)).max(0))
            * i64::from((bottom.min(b) - top.max(t)).max(0));
        let gap_x = (l - right).max(left - r).max(0);
        let gap_y = (t - bottom).max(top - b).max(0);
        (overlap, -(i64::from(gap_x) + i64::from(gap_y)))
    };
    let area = work_areas
        .iter()
        .rev()
        .max_by_key(|area| closeness(area))
        .copied()
        .unwrap_or(primary);
    Some(note_position(wizard, size, area, gap))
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

/// The Try it demo: Howl's built-in rules type [`DEMO_LINE`] into a scratch note
/// Howl opened, in preview, so the step waits for the user's Go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoState {
    Idle,
    Running,
    /// Howl typed the line and saw the note change.
    Done,
    /// The user stopped or skipped the step before it typed.
    Stopped,
    /// The step ran into something else and did not finish.
    Failed,
    /// Another request was still running, so the demo did not start.
    Busy,
}

impl DemoState {
    /// How a demo that ended with `outcome` went.
    pub fn ended(outcome: Option<StepOutcome>) -> Self {
        match outcome {
            Some(StepOutcome::Completed(
                howlpc::verification::contract::Verification::Verified,
            )) => Self::Done,
            Some(StepOutcome::Stopped | StepOutcome::Skipped) => Self::Stopped,
            _ => Self::Failed,
        }
    }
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
    pub demo: DemoState,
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
            demo: DemoState::Idle,
            models: Some(ModelSettings::Off),
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(self.download, VoiceDownloadState::Downloading(_))
            || matches!(self.mic_test, MicTestOutcome::Running { .. })
            || self.demo == DemoState::Running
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
            WizardStep::TryIt => Some(match self.demo {
                DemoState::Running => "&Stop demo",
                _ => "&Run demo",
            }),
            WizardStep::Welcome | WizardStep::QuickGuide | WizardStep::Models => None,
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
            WizardStep::TryIt => true,
            WizardStep::Welcome | WizardStep::QuickGuide | WizardStep::Models => false,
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
            WizardStep::TryIt => match self.demo {
                DemoState::Idle => "Click Run demo to try it, or Next to skip it.",
                DemoState::Running => {
                    "Howl outlines the note and waits. Click Go on the Stop bar to let it type, or Stop to end the demo."
                }
                DemoState::Done => {
                    return format!(
                        "Done: Howl typed \"{DEMO_LINE}\" and saw the note change. In any app, the name of a button or box you can see works the same way."
                    );
                }
                DemoState::Stopped => {
                    "The demo stopped before it typed. Click Run demo to try again, or Next to skip it."
                }
                DemoState::Failed => {
                    "The demo did not finish, and nothing else changed. Click Run demo to try again, or Next to skip it."
                }
                DemoState::Busy => {
                    "Howl is still running another request. Stop it with Esc twice, then click Run demo."
                }
            }
            .into(),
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
    fn the_first_step_introduces_the_wolf() {
        let welcome = WizardStep::Welcome.body();
        assert!(welcome.contains("wolf"), "{welcome}");
        assert!(!welcome.contains("Nothing leaves"), "{welcome}");
        assert!(
            welcome.contains("online only when you sign in to or switch on a cloud model"),
            "{welcome}"
        );
        assert!(welcome.contains("downloads you agree to"), "{welcome}");
        let state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        for step in WizardStep::ALL {
            for text in [step.heading(), step.body()] {
                assert!(!text.to_lowercase().contains("fallback"), "{text:?}");
            }
        }
        assert_eq!(state.primary_button_label(), None);
    }

    #[test]
    fn try_it_offers_a_demo_that_needs_no_model_or_download_and_can_be_skipped() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        state.step = WizardStep::TryIt;
        let body = WizardStep::TryIt.body();
        for promise in [
            "no AI model",
            "no download",
            "scratch note it opens itself",
            "Go on the Stop bar",
            "Nothing else changes",
            "the note closes when you leave this step",
        ] {
            assert!(body.contains(promise), "{promise}: {body}");
        }
        assert_eq!(state.primary_button_label(), Some("&Run demo"));
        assert!(state.primary_button_enabled());
        assert!(!state.is_busy(), "Next and Skip stay available");
        assert!(state.status_text().contains("Next to skip it"));
    }

    #[test]
    fn a_running_demo_offers_stop_and_holds_the_wizard_until_it_ends() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        state.step = WizardStep::TryIt;
        state.demo = DemoState::Running;
        assert_eq!(state.primary_button_label(), Some("&Stop demo"));
        assert!(state.primary_button_enabled());
        assert!(state.is_busy());
        assert!(state.status_text().contains("Click Go on the Stop bar"));

        for ended in [
            DemoState::Done,
            DemoState::Stopped,
            DemoState::Failed,
            DemoState::Busy,
        ] {
            state.demo = ended;
            assert_eq!(state.primary_button_label(), Some("&Run demo"), "{ended:?}");
            assert!(!state.is_busy(), "{ended:?}");
        }
    }

    #[test]
    fn the_demo_says_how_it_ended() {
        use howlpc::{safety::contract::Impact, verification::contract::Verification};
        assert_eq!(
            DemoState::ended(Some(StepOutcome::Completed(Verification::Verified))),
            DemoState::Done
        );
        for stopped in [StepOutcome::Stopped, StepOutcome::Skipped] {
            assert_eq!(DemoState::ended(Some(stopped)), DemoState::Stopped);
        }
        for failed in [
            None,
            Some(StepOutcome::Completed(Verification::Unknown)),
            Some(StepOutcome::Unmatched),
            Some(StepOutcome::NeedsConfirmation(Impact::Delete)),
        ] {
            assert_eq!(DemoState::ended(failed), DemoState::Failed, "{failed:?}");
        }

        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        state.step = WizardStep::TryIt;
        state.demo = DemoState::Done;
        assert!(
            state
                .status_text()
                .starts_with("Done: Howl typed \"Hello from Howl\"")
        );
        for retry in [DemoState::Stopped, DemoState::Failed, DemoState::Busy] {
            state.demo = retry;
            assert!(state.status_text().contains("Run demo"), "{retry:?}");
            assert!(!state.status_text().starts_with("Done"), "{retry:?}");
        }
    }

    /// The demo's instruction, run by the built-in rules on a note with one text box,
    /// shows what it will type, then types exactly the demo line into that box.
    #[test]
    fn the_demo_instruction_types_its_line_into_the_notes_only_text_box() {
        use crate::activity_log::Typed;
        use crate::shell::{Presenter, Preview, execute_command_in_window};
        use howlpc::{
            actions::{
                FixtureExecutor,
                contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
            },
            core::contract::{Planned, Proceed, SplitScope},
            uia::{
                FixtureUi,
                contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
            },
            verification::contract::Verification,
        };
        use std::time::Duration;

        struct Recording(FixtureExecutor, Vec<Action>);
        impl ActionExecutor for Recording {
            fn is_simulated(&self) -> bool {
                true
            }
            fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
                self.1.push(action.clone());
                self.0.execute(action, route)
            }
        }
        struct Shown(Vec<Preview>);
        impl Presenter for Shown {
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
            fn about_to_act(&mut self, preview: &Preview) -> Proceed {
                self.0.push(preview.clone());
                Proceed::Act
            }
            fn stopped(&self) -> bool {
                false
            }
            fn paused(&self) -> bool {
                false
            }
        }

        let element = |id, role, name: &str| Element {
            reference: ElementRef { snapshot: 1, id },
            role,
            name: name.into(),
        };
        let note = Snapshot {
            version: 1,
            quality: TreeQuality::Usable,
            elements: vec![
                element(1, Role::Other, "Scratch note"),
                element(2, Role::Edit, "Scratch note"),
            ],
        };
        let mut reader = FixtureUi::new(note.clone(), []);
        let mut events = FixtureUi::new(note.clone(), []);
        let mut actions = Recording(FixtureExecutor::new(note, events.event_sink()), Vec::new());
        let mut shown = Shown(Vec::new());
        let result = execute_command_in_window(
            &mut SplitScope {
                reader: &mut reader,
                events: &mut events,
                actions: &mut actions,
            },
            &mut shown,
            DEMO_INSTRUCTION,
            false,
            None,
            None,
            None,
            Duration::from_millis(200),
        );
        assert_eq!(
            result.outcome,
            StepOutcome::Completed(Verification::Verified)
        );
        assert_eq!(result.confirmation, None, "typing into the note never asks");
        assert_eq!(shown.0.len(), 1, "one step is shown before it runs");
        let typed: Vec<_> = actions.1.iter().map(|action| &action.operation).collect();
        assert!(
            matches!(
                typed.as_slice(),
                [Operation::SetValue(text) | Operation::Append(text)] if text == DEMO_LINE
            ),
            "{typed:?}"
        );
        assert_eq!(actions.1[0].target, ElementRef { snapshot: 1, id: 2 });
    }

    #[test]
    fn the_demo_note_sits_beside_the_wizard_inside_the_work_area() {
        let work = [0, 0, 1920, 1040];
        let size = (360, 200);
        let inside = |(x, y): (i32, i32)| {
            x >= work[0] && y >= work[1] && x + size.0 <= work[2] && y + size.1 <= work[3]
        };
        let off = |(x, _): (i32, i32), wizard: [i32; 4]| x >= wizard[2] || x + size.0 <= wizard[0];

        let centred = [680, 300, 1240, 700];
        let right = note_position(centred, size, work, 8);
        assert_eq!(right, (1248, 300));
        assert!(inside(right) && off(right, centred));

        let at_right_edge = [1400, 900, 1920, 1300];
        let left = note_position(at_right_edge, size, work, 8);
        assert_eq!(left, (1032, 840), "left of it, raised into the work area");
        assert!(inside(left) && off(left, at_right_edge));

        let small_screen = [0, 0, 800, 600];
        let wide = [100, 50, 700, 450];
        let squeezed = note_position(wide, size, small_screen, 8);
        assert_eq!(squeezed, (440, 50));
        assert!(squeezed.0 + size.0 <= small_screen[2]);

        let second_monitor = [-1920, 0, 0, 1040];
        let there = note_position([-1240, 300, -680, 700], size, second_monitor, 8);
        assert!(there.0 >= -1920 && there.0 + size.0 <= 0, "{there:?}");
    }

    #[test]
    fn the_demo_note_opens_on_the_display_the_wizard_is_on() {
        let size = (368, 108);
        let primary = [0, 0, 1920, 1040];
        let fully_on = |(x, y): (i32, i32), [l, t, r, b]: [i32; 4]| {
            x >= l && y >= t && x + size.0 <= r && y + size.1 <= b
        };
        for (second, wizard) in [
            ([1920, -1080, 3840, 0], [2800, -700, 3360, -300]),
            ([0, -2160, 3840, 0], [2800, -1400, 3370, -960]),
            ([-2560, 0, 0, 1400], [-1200, 500, -640, 900]),
            ([1920, 0, 3840, 1040], [3300, 600, 3840, 1000]),
        ] {
            let note = note_origin(Some(wizard), size, &[primary, second], 8).unwrap();
            assert!(fully_on(note, second), "{wizard:?} on {second:?}: {note:?}");
            let [left, _, right, _] = wizard;
            assert!(
                note.0 >= right || note.0 + size.0 <= left,
                "{note:?} off {wizard:?}"
            );
        }

        let straddling = [1700, 100, 2260, 500];
        let right = [1920, 0, 3840, 1040];
        let note = note_origin(Some(straddling), size, &[primary, right], 8).unwrap();
        assert!(
            fully_on(note, right),
            "most of the wizard is on the right display"
        );

        let lost = [5000, 3000, 5560, 3400];
        let note = note_origin(Some(lost), size, &[primary, right], 8).unwrap();
        assert!(
            fully_on(note, right),
            "nearest display to a wizard on none: {note:?}"
        );

        let alone = note_origin(None, size, &[primary, right], 8).unwrap();
        assert!(fully_on(alone, primary), "without a wizard: {alone:?}");
        assert_eq!(note_origin(None, size, &[], 8), None);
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
        state.step = WizardStep::TryIt;
        for demo in [
            DemoState::Idle,
            DemoState::Running,
            DemoState::Done,
            DemoState::Stopped,
            DemoState::Failed,
            DemoState::Busy,
        ] {
            state.demo = demo;
            assert!(
                fits(&state.status_text(), WizardStep::TryIt.layout().status),
                "{demo:?}"
            );
        }
        state.demo = DemoState::Idle;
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
            ModelSettings::OpenCode {
                model: "a-long-opencode/model-name-v2".into(),
                go: true,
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
