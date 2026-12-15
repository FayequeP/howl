use std::{
    env,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_MENU, VK_SPACE,
};
use zipline::voice::windows::DesktopVoice;

use crate::{push_to_talk::Event, shell};

pub(super) struct Update {
    pub event: Event,
    pub detail: Option<&'static str>,
}

pub(super) struct Worker {
    start: Sender<()>,
    updates: Receiver<Update>,
    stopping: Arc<AtomicBool>,
}

impl Worker {
    pub fn new() -> std::io::Result<Self> {
        let (start, requests) = mpsc::channel();
        let (sender, updates) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        thread::Builder::new()
            .name("zipline-tray-voice".into())
            .spawn(move || work(requests, sender, &stop))?;
        Ok(Self {
            start,
            updates,
            stopping,
        })
    }

    pub fn start(&self) -> bool {
        self.start.send(()).is_ok()
    }

    pub fn update(&self) -> Result<Update, TryRecvError> {
        self.updates.try_recv()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
    }
}

fn load() -> Option<DesktopVoice> {
    let home = PathBuf::from(env::var_os("LOCALAPPDATA")?)
        .join("Zipline")
        .join("voice");
    DesktopVoice::load(
        &home.join("libvosk.dll"),
        &home.join("vosk-model-small-en-us-0.15"),
    )
    .ok()
}

fn shortcut_held() -> bool {
    [VK_CONTROL, VK_MENU, VK_SPACE]
        .into_iter()
        .all(|key| unsafe { GetAsyncKeyState(key.0.into()) }.is_negative())
}

fn work(requests: Receiver<()>, updates: Sender<Update>, stopping: &AtomicBool) {
    let mut voice = None;
    let post = |event, detail| updates.send(Update { event, detail });
    while requests.recv().is_ok() && !stopping.load(Ordering::Relaxed) {
        if voice.is_none() {
            voice = load();
        }
        let (outcome, detail) = if let Some(voice) = &mut voice {
            let held = || !stopping.load(Ordering::Relaxed) && shortcut_held();
            match voice.listen_while_held(
                held,
                || {
                    let _ = post(Event::CaptureStarted, None);
                },
                || {
                    let _ = post(Event::Released, None);
                },
            ) {
                Ok(Some(text)) if !stopping.load(Ordering::Relaxed) => {
                    let outcome = shell::run_demo(&text, |_| false);
                    (Some(outcome), shell::voice_status(outcome))
                }
                Ok(_) => (
                    None,
                    "No speech captured. Hold the shortcut until you finish speaking.",
                ),
                Err(_) => (
                    None,
                    "Could not capture speech. Check your microphone or type instead.",
                ),
            }
        } else {
            (
                None,
                "Offline voice isn't set up. See the README or type instead.",
            )
        };
        if post(Event::Finished(outcome), Some(detail)).is_err() {
            break;
        }
    }
}
