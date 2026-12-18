//! Offline spoken replies with Windows' own speech synthesis (SAPI).
//!
//! The voice lives on its own thread: the tray only hands it text or a stop, so a
//! sentence is never spoken on the thread that drives a window. SAPI is a COM
//! apartment, so that thread initializes COM, keeps its message queue moving while the
//! voice speaks, and replaces or stops a sentence with `SPF_PURGEBEFORESPEAK`. Nothing
//! here opens a window or asks for input: speaking cannot take the focus.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Media::Speech::{
            ISpVoice, SPF_ASYNC, SPF_PURGEBEFORESPEAK, SPRS_IS_SPEAKING, SPVOICESTATUS,
        },
        System::Com::{
            CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        },
    },
    core::{GUID, PCWSTR},
};

/// SAPI's voice class, `CLSID_SpVoice` from sapi.h.
const SP_VOICE: GUID = GUID::from_u128(0x96749377_3391_11d2_9ee3_00c04f797396);

/// The flags that let `Speak` return while it talks and drop what was queued.
const REPLACE: u32 = SPF_ASYNC.0 as u32 | SPF_PURGEBEFORESPEAK.0 as u32;

/// How long the voice thread waits for a command before it pumps COM messages.
const PUMP: Duration = Duration::from_millis(20);

/// Whether a SAPI running state means the voice is still speaking. A finished reply
/// reports `SPRS_DONE` (1), not 0, so only the `SPRS_IS_SPEAKING` bit counts.
pub fn is_speaking(running_state: u32) -> bool {
    running_state & SPRS_IS_SPEAKING.0 as u32 != 0
}

enum Command {
    Say(String),
    Stop,
}

/// The system voice, reached from any thread. Cloning is cheap; there is one voice.
#[derive(Clone)]
pub struct Speech {
    commands: Sender<Command>,
    speaking: Arc<AtomicBool>,
}

impl Speech {
    pub fn new() -> Self {
        let (commands, work) = mpsc::channel();
        let speaking = Arc::new(AtomicBool::new(false));
        let thread_speaking = Arc::clone(&speaking);
        let spawned = thread::Builder::new()
            .name("howl-speech".into())
            .spawn(move || speak(work, thread_speaking));
        if spawned.is_err() {
            // No thread, no speech: drop the sender side so say/stop report it.
            let (dead, _) = mpsc::channel();
            return Self {
                commands: dead,
                speaking,
            };
        }
        Self { commands, speaking }
    }

    /// Speak `text`, cutting off whatever was being said.
    pub fn say(&self, text: &str) -> bool {
        self.commands.send(Command::Say(text.to_owned())).is_ok()
    }

    /// Silence the voice.
    pub fn stop(&self) -> bool {
        self.commands.send(Command::Stop).is_ok()
    }

    /// Whether the voice may still be speaking. The speech thread keeps it current,
    /// so it is at most one pump (20 ms) old.
    pub fn speaking(&self) -> bool {
        self.speaking.load(Ordering::Relaxed)
    }
}

impl Default for Speech {
    fn default() -> Self {
        Self::new()
    }
}

fn speak(work: Receiver<Command>, speaking: Arc<AtomicBool>) {
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !initialized.is_ok() && initialized != windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            return;
        }
        let uninit = initialized.is_ok();
        let voice: Option<ISpVoice> = CoCreateInstance(&SP_VOICE, None, CLSCTX_ALL).ok();
        if let Some(voice) = voice {
            loop {
                match work.recv_timeout(PUMP) {
                    Ok(Command::Say(text)) => {
                        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
                        // Asking the voice to speak is not playback: `speaking` is only
                        // ever SAPI's own running state, from the pump below.
                        let _ = voice.Speak(PCWSTR(text.as_ptr()), REPLACE, None);
                    }
                    Ok(Command::Stop) => {
                        let _ = voice.Speak(PCWSTR::null(), REPLACE, None);
                        speaking.store(false, Ordering::Relaxed);
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        pump();
                        let mut status = SPVOICESTATUS::default();
                        speaking.store(
                            voice.GetStatus(&mut status, std::ptr::null_mut()).is_ok()
                                && is_speaking(status.dwRunningState),
                            Ordering::Relaxed,
                        );
                    }
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = voice.Speak(PCWSTR::null(), REPLACE, None);
                        speaking.store(false, Ordering::Relaxed);
                        break;
                    }
                }
            }
        }
        if uninit {
            CoUninitialize();
        }
    }
}

/// Keep the apartment's message queue moving while the voice speaks.
fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_system_voice_takes_a_reply_and_a_stop() {
        let speech = Speech::new();
        // Give the thread time to join COM and create the voice before asking it.
        thread::sleep(Duration::from_millis(100));
        assert!(speech.say("Howl speaks replies."), "the voice is running");
        assert!(speech.stop(), "the voice can be silenced");
    }
}
