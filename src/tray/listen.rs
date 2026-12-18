//! The hands-free listener: one background thread that owns the microphone while the
//! open mic is on or a command runs, and turns what it hears into instructions or a
//! spoken stop. Audio is decoded offline on this PC and never leaves it.

use howlpc::{
    commands::{self, speech::is_dictation},
    llm::server::IDLE_UNLOAD,
    uia::contract::{Snapshot, TreeQuality},
    voice::{
        PhraseBiased,
        handsfree::{Listen, ListenEvent, Mode},
        windows::{Microphone, Vosk},
    },
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::WaitForSingleObject,
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::voice::{SETUP_UNAVAILABLE, voice_files};

const POLL: Duration = Duration::from_millis(15);
const REST: Duration = Duration::from_millis(100);
/// Audio packets to drain per wake; the microphone delivers them in bursts.
const DRAIN: usize = 32;

/// What the listener heard that the tray must act on.
#[derive(Debug)]
pub enum Heard {
    /// A hands-free instruction, ready to run like a spoken push-to-talk one.
    Utterance(String),
    /// The open microphone heard nothing for its idle limit.
    Idle,
    /// The microphone or the voice engine could not be used.
    Failed,
}

/// The tray's handle on the listener thread. Dropping it closes the thread.
pub struct HandsFree {
    mode: Arc<AtomicU8>,
    quit: Arc<AtomicBool>,
    heard: Receiver<Heard>,
    thread: Option<JoinHandle<()>>,
}

impl HandsFree {
    /// Starts the thread. `stop_message` is posted to `window` when a stop phrase is
    /// heard, the same message Esc twice posts.
    pub fn start(window: HWND, stop_message: u32) -> std::io::Result<Self> {
        let mode = Arc::new(AtomicU8::new(Mode::Off as u8));
        let quit = Arc::new(AtomicBool::new(false));
        let (sender, heard) = mpsc::channel();
        let (thread_mode, thread_quit) = (Arc::clone(&mode), Arc::clone(&quit));
        let window = window.0 as isize;
        let thread = thread::Builder::new()
            .name("howl-hands-free".into())
            .spawn(move || {
                listen(
                    thread_mode,
                    thread_quit,
                    sender,
                    HWND(window as *mut _),
                    stop_message,
                )
            })?;
        Ok(Self {
            mode,
            quit,
            heard,
            thread: Some(thread),
        })
    }

    /// What to listen for from now on. The microphone opens for anything but Off.
    pub fn set_mode(&self, mode: Mode) {
        self.mode.store(mode as u8, Ordering::Relaxed);
    }

    pub fn heard(&self) -> Result<Heard, TryRecvError> {
        self.heard.try_recv()
    }
}

impl Drop for HandsFree {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn shared_mode(shared: &AtomicU8) -> Mode {
    match shared.load(Ordering::Relaxed) {
        value if value == Mode::Open as u8 => Mode::Open,
        value if value == Mode::Stop as u8 => Mode::Stop,
        _ => Mode::Off,
    }
}

fn listen(
    shared: Arc<AtomicU8>,
    quit: Arc<AtomicBool>,
    heard: Sender<Heard>,
    window: HWND,
    stop_message: u32,
) {
    let mut engine: Option<Engine> = None;
    let mut off_since = Instant::now();
    // A mode that failed is not retried until the mode changes, so a PC without a
    // voice model or microphone stays quiet instead of looping on errors.
    let mut failed: Option<Mode> = None;
    loop {
        if quit.load(Ordering::Relaxed) {
            return;
        }
        let wanted = shared_mode(&shared);
        match wanted {
            Mode::Off => {
                if let Some(loaded) = &mut engine {
                    loaded.release();
                    // The model stays for the same idle time as push-to-talk's.
                    if off_since.elapsed() >= IDLE_UNLOAD {
                        engine = None;
                    }
                }
                failed = None;
                thread::sleep(REST);
                continue;
            }
            wanted if failed == Some(wanted) => thread::sleep(REST),
            wanted => {
                off_since = Instant::now();
                if engine.is_none() {
                    match Engine::load(window, stop_message) {
                        Ok(loaded) => engine = Some(loaded),
                        Err(detail) => {
                            failed = Some(wanted);
                            report(&heard, wanted, detail);
                            continue;
                        }
                    }
                }
                let result = engine
                    .as_mut()
                    .expect("the engine was just loaded")
                    .run(wanted, &shared, &quit, &heard);
                if let Err(detail) = result {
                    failed = Some(wanted);
                    report(&heard, wanted, detail);
                }
            }
        }
    }
}

/// Tells the tray about a failure only when the open microphone is what failed; a stop
/// watch that cannot start must not disturb the command it runs beside.
fn report(heard: &Sender<Heard>, mode: Mode, detail: String) {
    if mode == Mode::Open {
        howlpc::voice::diag::record_error("tray.hands-free", &detail);
        let _ = heard.send(Heard::Failed);
    } else {
        howlpc::voice::diag::record_error("tray.spoken-stop", &detail);
    }
}

struct Engine {
    listen: Listen<Microphone, PhraseBiased<Vosk, Vosk>, Vosk>,
    event: HANDLE,
    window: HWND,
    stop_message: u32,
}

impl Engine {
    fn load(window: HWND, stop_message: u32) -> Result<Self, String> {
        let (dll, model) = voice_files().ok_or_else(|| SETUP_UNAVAILABLE.to_string())?;
        let vocabulary = commands::vocabulary(&Snapshot {
            version: 0,
            quality: TreeQuality::Usable,
            elements: Vec::new(),
        });
        let engine = Vosk::load(&dll, &model)
            .map_err(|error| format!("Could not load the offline voice engine: {error}"))?;
        // The stop check reads an open-vocabulary transcript: a recognizer limited to
        // the stop phrases would force "don't stop" or "shop" into one of them.
        let stop = engine.open_vocabulary();
        let phrases = engine
            .with_phrases(&vocabulary)
            .map_err(|error| format!("Could not load the offline voice engine: {error}"))?;
        let open = engine.open_vocabulary();
        drop(engine);
        let mic =
            Microphone::new().map_err(|_| "Could not open the Windows microphone.".to_string())?;
        let event = mic.event();
        Ok(Self {
            listen: Listen::new(mic, PhraseBiased::new(phrases, open, is_dictation), stop),
            event,
            window,
            stop_message,
        })
    }

    /// Releases the microphone between activations, keeping the voice engine loaded.
    fn release(&mut self) {
        self.listen.cancel();
    }

    fn run(
        &mut self,
        mode: Mode,
        shared: &AtomicU8,
        quit: &AtomicBool,
        heard: &Sender<Heard>,
    ) -> Result<(), String> {
        self.listen.set_mode(mode);
        self.listen
            .start()
            .map_err(|_| "Could not start listening on your microphone.".to_string())?;
        loop {
            if quit.load(Ordering::Relaxed) {
                self.release();
                return Ok(());
            }
            if self.listen.mode() != mode || shared_mode(shared) != mode {
                self.release();
                return Ok(());
            }
            let ready = unsafe { WaitForSingleObject(self.event, POLL.as_millis() as u32) };
            if ready != WAIT_OBJECT_0 && ready != WAIT_TIMEOUT {
                self.release();
                return Err("Microphone input was interrupted.".into());
            }
            for _ in 0..DRAIN {
                match self.listen.poll() {
                    Ok(Some(ListenEvent::Utterance(text))) => {
                        let _ = heard.send(Heard::Utterance(text));
                    }
                    Ok(Some(ListenEvent::Stop)) => unsafe {
                        let _ = PostMessageW(
                            Some(self.window),
                            self.stop_message,
                            windows::Win32::Foundation::WPARAM(0),
                            windows::Win32::Foundation::LPARAM(0),
                        );
                    },
                    Ok(Some(ListenEvent::Idle)) => {
                        let _ = heard.send(Heard::Idle);
                    }
                    Ok(None) => break,
                    Err(_) => {
                        self.release();
                        return Err("Could not process audio from your microphone.".into());
                    }
                }
            }
        }
    }
}
