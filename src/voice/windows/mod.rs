mod mic;
mod vosk;

use std::{
    error::Error,
    path::Path,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Console::{
            CONSOLE_MODE, FOCUS_EVENT, GetConsoleMode, GetStdHandle, INPUT_RECORD, KEY_EVENT,
            ReadConsoleInputW, STD_INPUT_HANDLE,
        },
        Threading::{INFINITE, WaitForMultipleObjects},
    },
    UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_SPACE},
};

use super::{PushToTalk, contract::VoiceInput, streaming::MAX_SECONDS};
pub use mic::Microphone;
pub use vosk::Vosk;

/// Listen for a single push-to-talk utterance in the foreground Windows console.
/// The callback may plan speculatively; only the returned transcript is final.
pub fn listen_once(
    dll: &Path,
    model: &Path,
    mut on_partial: impl FnMut(&str),
) -> Result<Option<String>, Box<dyn Error>> {
    let console = unsafe { GetStdHandle(STD_INPUT_HANDLE)? };
    unsafe { GetConsoleMode(console, &mut CONSOLE_MODE::default()) }
        .map_err(|_| "push-to-talk requires an interactive Windows console")?;
    let decoder = Vosk::load(dll, model)?;
    let mic = Microphone::new()?;
    let handles = [console, mic.event()];
    let mut voice = PushToTalk::new(mic, decoder);
    let mut deadline: Option<Instant> = None;
    eprintln!("Hold Space to talk, release to submit, or press Esc to cancel.");

    loop {
        let wait = match deadline {
            None => INFINITE,
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("push-to-talk timed out; limit is 30 seconds".into());
                }
                remaining.as_millis().max(1) as u32
            }
        };
        let ready = unsafe { WaitForMultipleObjects(&handles, false, wait) };
        if ready == WAIT_TIMEOUT {
            continue;
        }
        if ready.0 == WAIT_OBJECT_0.0 + 1 {
            if deadline.is_some() {
                // The event can coalesce notifications for multiple completed buffers.
                for _ in 0..mic::BUFFER_COUNT {
                    if let Some(partial) = voice.poll_partial()? {
                        on_partial(&partial);
                    }
                }
            }
            continue;
        }
        if ready != WAIT_OBJECT_0 {
            return Err("could not wait for console or microphone input".into());
        }
        let mut record = [INPUT_RECORD::default()];
        let mut count = 0;
        unsafe { ReadConsoleInputW(console, &mut record, &mut count)? };
        if count == 0 {
            continue;
        }
        let record = record[0];
        let event = u32::from(record.EventType);
        if event == FOCUS_EVENT && deadline.is_some() {
            if !unsafe { record.Event.FocusEvent }.bSetFocus.as_bool() {
                return Ok(None);
            }
        } else if event == KEY_EVENT {
            let key = unsafe { record.Event.KeyEvent };
            let pressed = key.bKeyDown.as_bool();
            match key.wVirtualKeyCode {
                code if code == VK_ESCAPE.0 && pressed => return Ok(None),
                code if code == VK_SPACE.0 && pressed && deadline.is_none() => {
                    voice.press_to_talk()?;
                    deadline = Some(Instant::now() + Duration::from_secs(MAX_SECONDS));
                }
                code if code == VK_SPACE.0 && !pressed && deadline.is_some() => {
                    return Ok(voice.release_and_transcribe()?);
                }
                _ => {}
            }
        }
    }
}
