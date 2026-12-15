use std::{
    fs, io,
    path::{Path, PathBuf},
};

use zipline::voice::{
    mic_check::{MicStatus, SPEECH_LEVEL_THRESHOLD},
    setup::{DownloadProgress, SetupError, VoiceInstallStatus},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WizardStep {
    VoiceModel = 0,
    MicCheck = 1,
    QuickGuide = 2,
    TryVoice = 3,
}

impl WizardStep {
    pub fn from_one_based(step: usize) -> Option<Self> {
        match step {
            1 => Some(Self::VoiceModel),
            2 => Some(Self::MicCheck),
            3 => Some(Self::QuickGuide),
            4 => Some(Self::TryVoice),
            _ => None,
        }
    }

    pub fn next(self) -> Option<Self> {
        match self {
            Self::VoiceModel => Some(Self::MicCheck),
            Self::MicCheck => Some(Self::QuickGuide),
            Self::QuickGuide => Some(Self::TryVoice),
            Self::TryVoice => None,
        }
    }

    pub fn prev(self) -> Option<Self> {
        match self {
            Self::VoiceModel => None,
            Self::MicCheck => Some(Self::VoiceModel),
            Self::QuickGuide => Some(Self::MicCheck),
            Self::TryVoice => Some(Self::QuickGuide),
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::VoiceModel => "Step 1 of 4 · Offline voice setup",
            Self::MicCheck => "Step 2 of 4 · Microphone check",
            Self::QuickGuide => "Step 3 of 4 · Quick guide",
            Self::TryVoice => "Step 4 of 4 · First spoken task",
        }
    }

    pub fn heading(self) -> &'static str {
        match self {
            Self::VoiceModel => "Set up offline voice",
            Self::MicCheck => "Check your microphone",
            Self::QuickGuide => "How Zipline works",
            Self::TryVoice => "Try your first spoken task",
        }
    }

    pub fn body(self) -> &'static str {
        match self {
            Self::VoiceModel => concat!(
                "Zipline listens to your voice offline on this PC — free, no account, and no GPU required.\r\n\r\n",
                "One-time download: ~54 MB. ",
                "Audio stays on your PC and is never uploaded."
            ),
            Self::MicCheck => concat!(
                "Zipline uses your default Windows microphone when you talk. ",
                "Audio stays in memory and is never saved to disk.\r\n\r\n",
                "We check that Windows sees your microphone and that it picks up your voice clearly."
            ),
            Self::QuickGuide => concat!(
                "1. Talk anytime: hold Ctrl+Alt+Space from any app to speak, without switching windows.\r\n\r\n",
                "2. Say a command: wait for Listening, say a command like \"click save\", then release the shortcut.\r\n\r\n",
                "3. Stay in control: Zipline outlines the control for one second; Esc twice stops it. ",
                "It asks first for Send, Delete, Pay, Install or permission controls, and for OK or Yes in a window that mentions one; it blocks admin prompts."
            ),
            Self::TryVoice => concat!(
                "Practice safely — this uses Zipline's built-in simulation and will not change anything on your desktop.\r\n\r\n",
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
}

impl WizardState {
    pub fn new(voice_status: VoiceInstallStatus, mic_status: MicStatus) -> Self {
        Self {
            step: WizardStep::VoiceModel,
            voice_status,
            download: VoiceDownloadState::Idle,
            mic_status,
            mic_test: MicTestOutcome::NotRun,
            practice: PracticeState::Idle,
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
            WizardStep::QuickGuide => None,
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
            WizardStep::QuickGuide => false,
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
            WizardStep::VoiceModel => None,
            WizardStep::MicCheck => Some("&Check again"),
            WizardStep::QuickGuide | WizardStep::TryVoice => None,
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
            WizardStep::QuickGuide | WizardStep::TryVoice => None,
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
                    "Microphone works! Zipline heard you clearly. Click Next to continue.".into()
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
            WizardStep::QuickGuide => {
                "Tip: you can reopen this guide or set up voice anytime from the Zipline tray menu."
                    .into()
            }
            WizardStep::TryVoice => match &self.practice {
                PracticeState::Idle => {
                    if !self.voice_ready() {
                        "Offline voice model is not installed yet. Go Back to Step 1 to download it before practicing.".into()
                    } else if !self.mic_status.is_ready() {
                        format!(
                            "{} Go Back to Step 2 to fix your microphone before practicing.",
                            self.mic_status.summary()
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
                    format!("Heard \"{transcript}\" -> Verified! You're ready to use Zipline. Click Finish, then hold Ctrl+Alt+Space anytime to talk.")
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
            .join("Zipline")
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
    use std::time::{SystemTime, UNIX_EPOCH};
    use zipline::voice::setup::VoicePaths;

    #[test]
    fn walks_all_four_wizard_steps_forward_and_back() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        assert_eq!(state.step, WizardStep::VoiceModel);
        assert!(!state.go_back());
        assert!(state.go_next());
        assert_eq!(state.step, WizardStep::MicCheck);
        assert!(state.go_next());
        assert_eq!(state.step, WizardStep::QuickGuide);
        assert!(state.go_next());
        assert_eq!(state.step, WizardStep::TryVoice);
        assert!(!state.go_next());
        assert_eq!(state.step.next_button_label(), "&Finish");
        assert!(state.go_back());
        assert_eq!(state.step, WizardStep::QuickGuide);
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
        assert!(guide.contains("ok or yes in a window"), "{guide}");
        assert!(guide.contains("one second"), "{guide}");
    }

    #[test]
    fn wizard_is_strictly_voice_only_with_no_typing_or_fallback_copy() {
        let mut state = WizardState::new(VoiceInstallStatus::NotInstalled, MicStatus::NoMicrophone);
        for step in [
            WizardStep::VoiceModel,
            WizardStep::MicCheck,
            WizardStep::QuickGuide,
            WizardStep::TryVoice,
        ] {
            state.step = step;
            for text in [
                step.heading().to_lowercase(),
                step.body().to_lowercase(),
                state.status_text().to_lowercase(),
                state
                    .primary_button_label()
                    .unwrap_or_default()
                    .to_lowercase(),
                state
                    .secondary_button_label()
                    .unwrap_or_default()
                    .to_lowercase(),
            ] {
                assert!(!text.contains("type"), "unexpected 'type' in {text:?}");
                assert!(!text.contains("typing"), "unexpected 'typing' in {text:?}");
                assert!(
                    !text.contains("fallback"),
                    "unexpected 'fallback' in {text:?}"
                );
            }
        }
    }

    #[test]
    fn tracks_first_run_marker_file_and_cli_flags() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "zipline-first-run-test-{}-{nanos}",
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
