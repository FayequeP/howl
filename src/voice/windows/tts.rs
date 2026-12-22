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
        atomic::{AtomicU64, Ordering},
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
    /// The reply's number and its words.
    Say(u64, String),
    Stop,
}

/// The system voice, reached from any thread. Cloning is cheap; there is one voice.
#[derive(Clone)]
pub struct Speech {
    commands: Sender<Command>,
    replies: Arc<Replies>,
}

/// Replies are numbered from 1, so the sound of one being cut off is never taken for
/// the one that replaces it: cutting off can take a while.
#[derive(Default)]
struct Replies {
    /// The last reply asked for.
    asked: AtomicU64,
    /// The reply last seen playing, or 0 for none.
    playing: AtomicU64,
}

impl Speech {
    pub fn new() -> Self {
        Self::with(on_system_voice)
    }

    /// Speech through the voice `run` opens on the speech thread, where it must stay.
    fn with(run: impl FnOnce(&dyn Fn(&dyn Voice)) + Send + 'static) -> Self {
        let (commands, work) = mpsc::channel();
        let replies = Arc::new(Replies::default());
        let thread_replies = Arc::clone(&replies);
        // No thread, or no voice on it, drops the receiver, so say/stop report it.
        let _ = thread::Builder::new()
            .name("howl-speech".into())
            .spawn(move || run(&|voice| serve(&work, &thread_replies, voice)));
        Self { commands, replies }
    }

    /// Speak `text`, cutting off whatever was being said.
    pub fn say(&self, text: &str) -> bool {
        let reply = self.replies.asked.fetch_add(1, Ordering::Relaxed) + 1;
        self.commands
            .send(Command::Say(reply, text.to_owned()))
            .is_ok()
    }

    /// Silence the voice.
    pub fn stop(&self) -> bool {
        self.commands.send(Command::Stop).is_ok()
    }

    /// Whether the last reply asked for may still be playing. The speech thread keeps
    /// it current, so it is at most one pump (20 ms) old.
    pub fn speaking(&self) -> bool {
        let playing = self.replies.playing.load(Ordering::Relaxed);
        playing != 0 && playing == self.replies.asked.load(Ordering::Relaxed)
    }
}

impl Default for Speech {
    fn default() -> Self {
        Self::new()
    }
}

/// The voice the speech thread drives.
trait Voice {
    /// Drop what is being said, then say `text`, if any.
    fn replace(&self, text: Option<&str>);
    /// Whether the voice is playing now.
    fn playing(&self) -> bool;
}

impl Voice for ISpVoice {
    fn replace(&self, text: Option<&str>) {
        let text: Option<Vec<u16>> = text.map(|text| text.encode_utf16().chain([0]).collect());
        let text = text
            .as_ref()
            .map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr()));
        let _ = unsafe { self.Speak(text, REPLACE, None) };
    }

    fn playing(&self) -> bool {
        pump();
        let mut status = SPVOICESTATUS::default();
        unsafe { self.GetStatus(&mut status, std::ptr::null_mut()) }.is_ok()
            && is_speaking(status.dwRunningState)
    }
}

/// Open the system voice in its own COM apartment and hand it to `serve`.
fn on_system_voice(serve: &dyn Fn(&dyn Voice)) {
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if !initialized.is_ok() && initialized != windows::Win32::Foundation::RPC_E_CHANGED_MODE {
            return;
        }
        if let Ok(voice) = CoCreateInstance::<_, ISpVoice>(&SP_VOICE, None, CLSCTX_ALL) {
            serve(&voice);
        }
        if initialized.is_ok() {
            CoUninitialize();
        }
    }
}

fn serve(work: &Receiver<Command>, replies: &Replies, voice: &dyn Voice) {
    let mut current = 0;
    loop {
        // Only the last command waiting counts: a reply stopped or replaced before its
        // turn is never heard. A stop is carried out first, because cutting off can take
        // a while and the reply behind it may be stopped by then.
        let command = match work.recv_timeout(PUMP) {
            Ok(Command::Say(reply, text)) => {
                Ok(work.try_iter().last().unwrap_or(Command::Say(reply, text)))
            }
            other => other,
        };
        match command {
            // Asking the voice to speak is not playback: a reply plays only once the
            // voice's own running state says so, in the poll below.
            Ok(Command::Say(reply, text)) => {
                voice.replace(Some(&text));
                current = reply;
            }
            Ok(Command::Stop) => {
                voice.replace(None);
                replies.playing.store(0, Ordering::Relaxed);
            }
            Err(RecvTimeoutError::Timeout) => {
                let playing = if voice.playing() { current } else { 0 };
                replies.playing.store(playing, Ordering::Relaxed);
            }
            Err(RecvTimeoutError::Disconnected) => {
                voice.replace(None);
                replies.playing.store(0, Ordering::Relaxed);
                break;
            }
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
    use std::{
        sync::{Condvar, Mutex, atomic::AtomicBool},
        time::Instant,
    };
    use windows::Win32::{
        Foundation::HGLOBAL,
        Media::{
            Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX},
            Speech::{ISpStream, SpStream},
        },
        System::Com::{STREAM_SEEK_END, StructuredStorage::CreateStreamOnHGlobal},
    };

    /// SAPI's id for a wave stream described by a `WAVEFORMATEX`, `SPDFID_WaveFormatEx`
    /// from sapi.h.
    const WAVE_FORMAT_EX: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

    /// Speak `text` with the system voice into a stream in memory, never the speakers,
    /// and return how many bytes of audio it wrote.
    fn speak_into_memory(text: &str) -> windows::core::Result<u64> {
        unsafe {
            let voice: ISpVoice = CoCreateInstance(&SP_VOICE, None, CLSCTX_ALL)?;
            let memory = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
            let output: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL)?;
            // 16 kHz, 16-bit mono PCM: a format every SAPI voice can write.
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: 16_000,
                nAvgBytesPerSec: 32_000,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            output.SetBaseStream(&memory, &WAVE_FORMAT_EX, &format)?;
            voice.SetOutput(&output, false)?;
            let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
            // No flags: speak synchronously, so the stream is complete on return.
            voice.Speak(PCWSTR(text.as_ptr()), 0, None)?;
            let mut written = 0u64;
            memory.Seek(0, STREAM_SEEK_END, Some(&mut written))?;
            Ok(written)
        }
    }

    /// The same SAPI voice the tray speaks with turns a reply into audio. The audio
    /// goes to memory, so the test makes no sound, and SAPI's own voices need no
    /// network. Whether it is audible on real speakers is not checked here.
    #[test]
    fn the_system_voice_turns_a_reply_into_audio_in_memory() {
        let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        assert!(initialized.is_ok(), "COM starts on the test thread");
        let written = speak_into_memory("Done.");
        unsafe { CoUninitialize() };
        let written = written.expect("the system voice writes a reply to memory");
        // "Done." lasts a fraction of a second: well over 1,000 samples at 16 kHz.
        assert!(
            written > 2_000,
            "the reply is real audio, not {written} bytes"
        );
    }

    /// A voice whose cut-off waits for the test, as a slow SAPI purge does.
    #[derive(Default)]
    struct Slow {
        playing: AtomicBool,
        said: Mutex<Vec<String>>,
        cutting: AtomicBool,
        held: Mutex<bool>,
        released: Condvar,
    }

    impl Slow {
        fn hold(&self, held: bool) {
            *self.held.lock().unwrap() = held;
            self.released.notify_all();
        }

        fn said(&self) -> Vec<String> {
            self.said.lock().unwrap().clone()
        }
    }

    impl Voice for Arc<Slow> {
        fn replace(&self, text: Option<&str>) {
            self.cutting.store(true, Ordering::SeqCst);
            let held = self.held.lock().unwrap();
            drop(self.released.wait_while(held, |held| *held).unwrap());
            self.playing.store(false, Ordering::SeqCst);
            self.said.lock().unwrap().extend(text.map(str::to_owned));
            self.cutting.store(false, Ordering::SeqCst);
        }

        fn playing(&self) -> bool {
            self.playing.load(Ordering::SeqCst)
        }
    }

    fn slow_voice() -> (Speech, Arc<Slow>) {
        let slow = Arc::new(Slow::default());
        let voice = Arc::clone(&slow);
        (Speech::with(move |serve| serve(&voice)), slow)
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "never happened: {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_reply_waiting_for_the_last_one_to_be_cut_off_is_not_yet_speaking() {
        let (speech, voice) = slow_voice();
        speech.say("Done.");
        until("the first reply is said", || voice.said() == ["Done."]);
        voice.playing.store(true, Ordering::SeqCst);
        until("the first reply plays", || speech.speaking());

        voice.hold(true);
        speech.stop();
        speech.say("Here it is.");
        until("the cut-off starts", || {
            voice.cutting.load(Ordering::SeqCst)
        });
        let while_cutting = speech.speaking();
        voice.hold(false);
        until("the second reply is said", || voice.said().len() == 2);
        assert!(
            !while_cutting,
            "the first reply's sound was reported as the second's"
        );

        voice.playing.store(true, Ordering::SeqCst);
        until("the second reply plays", || speech.speaking());
    }

    #[test]
    fn a_reply_stopped_while_the_last_one_is_cut_off_is_never_said() {
        let (speech, voice) = slow_voice();
        speech.say("Done.");
        until("the first reply is said", || voice.said() == ["Done."]);

        voice.hold(true);
        // A new reply stops the last one, then speaks, as the tray does.
        speech.stop();
        speech.say("Here it is.");
        until("the cut-off starts", || {
            voice.cutting.load(Ordering::SeqCst)
        });
        speech.stop();
        voice.hold(false);
        // Dropping the last handle ends the speech thread once its work is done.
        drop(speech);
        until("the speech thread ends", || Arc::strong_count(&voice) == 1);
        assert_eq!(voice.said(), ["Done."], "a stopped reply was still said");
    }

    #[test]
    fn the_system_voice_takes_a_reply_and_a_stop() {
        let speech = Speech::new();
        // Give the thread time to join COM and create the voice before asking it.
        thread::sleep(Duration::from_millis(100));
        assert!(speech.say("Howl speaks replies."), "the voice is running");
        assert!(speech.stop(), "the voice can be silenced");
    }
}
