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
use zipline::voice::windows::DesktopVoice;

use crate::{push_to_talk::Event, shell};

pub(super) struct Update {
    pub event: Event,
    pub detail: Option<String>,
}

enum Request {
    Start,
    Unload(mpsc::SyncSender<()>),
}

pub(super) struct Worker {
    start: Sender<Request>,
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
        self.start.send(Request::Start).is_ok()
    }

    pub fn unload(&self) {
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        if self.start.send(Request::Unload(done_tx)).is_ok() {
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

fn load() -> Option<DesktopVoice> {
    let root = zipline::voice::setup::default_voice_root();
    if let zipline::voice::setup::VoiceInstallStatus::Ready(paths) =
        zipline::voice::setup::detect_configured_voice_install(root.as_deref())
        && let Ok(voice) = DesktopVoice::load(&paths.dll, &paths.model, &shell::demo_vocabulary())
    {
        return Some(voice);
    }
    let (dll, model) = voice_paths(
        env::var_os("LOCALAPPDATA").map(PathBuf::from),
        env::var_os("VOSK_DLL").map(PathBuf::from),
        env::var_os("VOSK_MODEL").map(PathBuf::from),
    )?;
    DesktopVoice::load(&dll, &model, &shell::demo_vocabulary()).ok()
}

fn shortcut_held() -> bool {
    [VK_CONTROL, VK_MENU, VK_SPACE]
        .into_iter()
        .all(|key| unsafe { GetAsyncKeyState(key.0.into()) }.is_negative())
}

fn work(requests: Receiver<Request>, updates: Sender<Update>, stopping: &AtomicBool) {
    let mut voice = None;
    let post = |event, detail| updates.send(Update { event, detail });
    while let Ok(request) = requests.recv() {
        if stopping.load(Ordering::Relaxed) {
            break;
        }
        if let Request::Unload(done) = request {
            voice = None;
            let _ = done.send(());
            continue;
        }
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
                    (Some(outcome), shell::voice_status(&text, outcome))
                }
                Ok(_) => (
                    None,
                    "No speech captured. Hold the shortcut until you finish speaking.".into(),
                ),
                Err(_) => (
                    None,
                    "Could not capture speech. Check your microphone or type instead.".into(),
                ),
            }
        } else {
            (
                None,
                "Offline voice isn't set up. See the README or type instead.".into(),
            )
        };
        if post(Event::Finished(outcome), Some(detail)).is_err() {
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
