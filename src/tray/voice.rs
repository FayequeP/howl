use std::{
    env,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::Duration,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SPACE,
};
use zipline::{
    commands,
    uia::contract::{Snapshot, TreeQuality},
    voice::{contract::VoiceUnavailable, diag, windows::DesktopVoice},
};

use crate::{
    live::{self, TargetWindow},
    push_to_talk::Event,
    shell::{ConfirmationDetail, PendingClarification},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HoldMode {
    Hotkey,
    Button,
}

pub(super) struct Request {
    pub target: Option<TargetWindow>,
    pub pending: Option<PendingClarification>,
    pub hold_mode: HoldMode,
}

pub(super) struct Update {
    pub event: Event,
    pub detail: Option<String>,
    pub clarification: Option<PendingClarification>,
    pub confirmation: Option<ConfirmationDetail>,
    pub target: Option<TargetWindow>,
}

enum WorkerMessage {
    Start(Request),
    Unload(mpsc::SyncSender<()>),
}

pub(super) struct Worker {
    start: Sender<WorkerMessage>,
    updates: Receiver<Update>,
    stopping: Arc<AtomicBool>,
    release_button: Arc<AtomicBool>,
}

impl Worker {
    pub fn new() -> std::io::Result<Self> {
        let (start, requests) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let release_button = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let release = release_button.clone();
        thread::Builder::new()
            .name("zipline-tray-voice".into())
            .spawn(move || work(requests, sender, &stop, &release))?;
        Ok(Self {
            start,
            updates,
            stopping,
            release_button,
        })
    }

    pub fn start(&self, request: Request) -> bool {
        self.release_button.store(false, Ordering::Relaxed);
        self.start.send(WorkerMessage::Start(request)).is_ok()
    }

    pub fn release_button(&self) {
        self.release_button.store(true, Ordering::Relaxed);
    }

    pub fn unload(&self) {
        self.release_button.store(true, Ordering::Relaxed);
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if self.start.send(WorkerMessage::Unload(done_tx)).is_ok() {
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        }
    }

    pub fn update(&self) -> Result<Update, TryRecvError> {
        self.updates.try_recv()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.release_button.store(true, Ordering::Relaxed);
    }
}

fn voice_paths(
    local_app_data: Option<PathBuf>,
    dll: Option<PathBuf>,
    model: Option<PathBuf>,
) -> Option<(PathBuf, PathBuf)> {
    let home = local_app_data.map(|root| root.join("Zipline").join("voice"));
    let default = |name| home.as_ref().map(|root| root.join(name));
    Some((
        dll.or_else(|| default("libvosk.dll"))?,
        model.or_else(|| default("vosk-model-small-en-us-0.15"))?,
    ))
}

const SETUP_UNAVAILABLE: &str =
    "Offline voice model not found. Install Vosk into %LOCALAPPDATA%\\Zipline\\voice.";
const MICROPHONE_UNAVAILABLE: &str =
    "Could not capture speech. Check your microphone and try again.";

fn microphone_unavailable(error: &dyn std::error::Error) -> String {
    let detail = diag::last_error().unwrap_or_else(|| {
        let message = error.to_string();
        diag::record_error("tray.voice", &message);
        message
    });
    diag::format_capture_failure(MICROPHONE_UNAVAILABLE, Some(&detail))
}

fn load() -> Result<DesktopVoice, String> {
    let vocabulary = commands::vocabulary(&Snapshot {
        version: 0,
        quality: TreeQuality::Usable,
        elements: Vec::new(),
    });
    let root = zipline::voice::setup::default_voice_root();
    if let zipline::voice::setup::VoiceInstallStatus::Ready(paths) =
        zipline::voice::setup::detect_configured_voice_install(root.as_deref())
    {
        match DesktopVoice::load(&paths.dll, &paths.model, &vocabulary) {
            Ok(voice) => return Ok(voice),
            Err(error) if error.is::<VoiceUnavailable>() => {
                return Err(microphone_unavailable(error.as_ref()));
            }
            Err(error) => {
                diag::record_error("tray.load", &error.to_string());
            }
        }
    }
    let (dll, model) = voice_paths(
        env::var_os("LOCALAPPDATA").map(PathBuf::from),
        env::var_os("VOSK_DLL").map(PathBuf::from),
        env::var_os("VOSK_MODEL").map(PathBuf::from),
    )
    .ok_or_else(|| SETUP_UNAVAILABLE.to_string())?;
    DesktopVoice::load(&dll, &model, &vocabulary).map_err(|error| {
        if error.is::<VoiceUnavailable>() {
            microphone_unavailable(error.as_ref())
        } else {
            diag::record_error("tray.load", &error.to_string());
            SETUP_UNAVAILABLE.to_string()
        }
    })
}

fn shortcut_held() -> bool {
    [VK_CONTROL, VK_MENU, VK_SPACE]
        .into_iter()
        .all(|key| unsafe { GetAsyncKeyState(key.0.into()) }.is_negative())
}

fn work(
    requests: Receiver<WorkerMessage>,
    updates: Sender<Update>,
    stopping: &AtomicBool,
    release_button: &AtomicBool,
) {
    let mut voice = None;
    let post = |update: Update| updates.send(update).is_ok();
    while let Ok(message) = requests.recv() {
        if stopping.load(Ordering::Relaxed) {
            break;
        }
        let request = match message {
            WorkerMessage::Unload(done) => {
                voice = None;
                let _ = done.send(());
                continue;
            }
            WorkerMessage::Start(request) => request,
        };
        let target = request.target.clone();
        let voice = match &mut voice {
            Some(voice) => voice,
            slot @ None => match load() {
                Ok(voice) => slot.insert(voice),
                Err(detail) => {
                    if !post(Update {
                        event: Event::Finished(None),
                        detail: Some(detail),
                        clarification: None,
                        confirmation: None,
                        target,
                    }) {
                        break;
                    }
                    continue;
                }
            },
        };
        let pending = request.pending.clone();
        let (outcome, detail, clarification, confirmation) = {
            let held = || {
                !stopping.load(Ordering::Relaxed)
                    && match request.hold_mode {
                        HoldMode::Hotkey => shortcut_held(),
                        HoldMode::Button => !release_button.load(Ordering::Relaxed),
                    }
            };
            match voice.listen_while_held(
                held,
                || {
                    let _ = post(Update {
                        event: Event::CaptureStarted,
                        detail: None,
                        clarification: None,
                        confirmation: None,
                        target: target.clone(),
                    });
                },
                || {
                    let _ = post(Update {
                        event: Event::Released,
                        detail: None,
                        clarification: None,
                        confirmation: None,
                        target: target.clone(),
                    });
                },
            ) {
                Ok(Some(text)) if !stopping.load(Ordering::Relaxed) => {
                    if let Some(target) = &target {
                        let result = live::run_on_window(target, &text, true, pending.as_ref());
                        (
                            Some(result.outcome),
                            result.message,
                            result.clarification,
                            result.confirmation,
                        )
                    } else {
                        (
                            None,
                            "No active app window found. Click an app window and try again.".into(),
                            None,
                            None,
                        )
                    }
                }
                Ok(_) => (
                    None,
                    "No speech captured. Hold Ctrl+Alt+Space until you finish speaking.".into(),
                    None,
                    None,
                ),
                Err(error) => (None, microphone_unavailable(error.as_ref()), None, None),
            }
        };
        if !post(Update {
            event: Event::Finished(outcome),
            detail: Some(detail),
            clarification,
            confirmation,
            target,
        }) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_either_vosk_path_independently_of_the_profile() {
        let profile = PathBuf::from("C:/Users/José/AppData/Local");
        let home = profile.join("Zipline").join("voice");
        let default_dll = home.join("libvosk.dll");
        let default_model = home.join("vosk-model-small-en-us-0.15");
        let dll = PathBuf::from("C:/vosk/libvosk.dll");
        let model = PathBuf::from("C:/vosk/model");
        assert_eq!(
            voice_paths(Some(profile.clone()), None, None),
            Some((default_dll.clone(), default_model.clone()))
        );
        assert_eq!(
            voice_paths(Some(profile.clone()), None, Some(model.clone())),
            Some((default_dll, model.clone()))
        );
        assert_eq!(
            voice_paths(Some(profile), Some(dll.clone()), None),
            Some((dll.clone(), default_model))
        );
        assert_eq!(
            voice_paths(None, Some(dll.clone()), Some(model.clone())),
            Some((dll, model))
        );
        assert_eq!(voice_paths(None, None, None), None);
    }
}
