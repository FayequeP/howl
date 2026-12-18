# Offline voice input

Howl recognizes speech offline on the CPU with Vosk. It needs no account,
API key, or GPU. CI checks it only through
[the voice harness](../../docs/voice-harness.md), with a virtual audio cable and
a simulated target; the tray's voice path and a physical microphone are
untested.

## Guided setup (recommended)

Launch **Howl Tray** (`cargo run --locked --bin howl-tray -- --setup`, or
automatically on first run after installing). Step 5, Offline voice setup,
downloads the official
CPU-only Vosk 0.3.45 Windows runtime and small English model into
`%LOCALAPPDATA%\HowlPC\voice`, verifies both SHA-256 checksums before
unpacking, and lets you test your microphone and try your first spoken command.

## Tray app

For manual tray setup, place `libvosk.dll` and its companion DLLs directly under
`%LOCALAPPDATA%\HowlPC\voice`, next to the extracted model directory
`vosk-model-small-en-us-0.15`. If your profile path contains non-ASCII
characters, move the model to an ASCII path and set `VOSK_MODEL` to its
full directory path. Set `VOSK_DLL` to the full path of a trusted
`libvosk.dll` if you keep the runtime somewhere else. Each setting overrides
only its own path. Set the variables before starting Howl Tray; if it's
already running, quit it from the tray menu and restart it.

Once voice is installed, start Howl Tray and hold **Ctrl+Alt+Space**. The
model loads on first use; wait for **Listening** before speaking, then release
the shortcut. Subsequent holds reuse the loaded model until you quit Howl.
If voice or your microphone isn't working, choose **Setup guide & voice...**
from the tray menu to repair it. Without a microphone, use
`--voice-file <path>` with `--voice` in the console.

## Hands-free and spoken stop

With **Hands-free mic** on in the tray menu, a tap of Ctrl+Alt+Space opens the
microphone instead of the typed box: each instruction ends after 700 ms of
silence and is sent as if it had been spoken with push-to-talk. The tray
tooltip says **Howl is listening** while it is open; another tap, Esc twice,
or 30 seconds without speech closes it. The setting is saved.

While any command runs, Howl keeps a small stop recognizer listening on the
same offline model, without the shortcut held. Saying exactly "stop",
"cancel", "howl stop", "stop howl" or "stop it" stops it as Esc twice does; a
stop word inside a longer sentence ("stop the music") does not. Audio is
decoded on this PC and never written to disk or sent anywhere.

## Console demo

On x64 Windows, extract the free
[Vosk 0.3.45 Windows release](https://github.com/alphacep/vosk-api/releases/tag/v0.3.45)
and [`vosk-model-small-en-us-0.15`](https://alphacephei.com/vosk/models).
Run from an interactive Windows console on the active desktop, replacing the
paths with the local files:

```powershell
cargo run --locked --release -- --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15"
```

Keep the runtime DLLs together and use only trusted runtime and model files.
Howl loads the DLL as native code. If the runtime cannot open a model under
a path with non-ASCII characters, try an ASCII path.

### Push-to-talk

After the prompt appears, hold **Space**, say “Um, could you tap the Save button,
please?”, and release **Space**. You don't need to say an exact command.
Press **Esc** to cancel without submitting. Each run listens for one utterance,
for at most 30 seconds. The Windows default microphone must be enabled and
accessible to desktop apps. Audio stays in memory and transcription is
offline. With Vosk, recognition prefers command words and the names on
screen, so a short command such as “click delete” is not heard as a
similar-sounding phrase; other speech, and text you dictate after “type,”
“set” or “search,” uses open vocabulary. The tray app biases recognition
toward the command words only, not the names on screen. After you release
**Space**, the app prints what it heard. While you speak, a partial transcript
that already matches a command only prints a notice.
Only the final transcript can trigger actions through the app's safety and
verification path. The examples use the built-in simulation; pass a supported
`--target` to use voice with a live app instead.

The speech resolver understands common variants like “launch,” “tap,” and
“look up.” When an explicit target shows up in the accessible UI, it can
also recover one small spelling error in a longer label if there is no tie.
For example, “click the blue Send button” can match an accessible label
“Blue Send”; Howl does not infer colors that aren't in the accessible name.
Join steps with “and” or “then”; after text or a search query, use “then” or
“and then” so a plain “and” stays part of what you said. Later steps stop if an
earlier step can't be verified or you decline its confirmation; after you
approve a step, the rest of the utterance runs. “Look up” fills a
visible accessible Search field; it doesn't launch a browser or submit a query
on its own.

`LocalSpeechFallback` is a hook for a local model to rephrase what the offline
rules miss. Nothing implements it outside the tests. The voice CLI's separate,
opt-in `--brain` provider can suggest one action for an unmatched clause; a
remote provider receives redacted text and element names, never audio. The
tray app has no provider.
On Windows, store a BYOK key with `howl byok-key set <provider> <ENV_VAR>`.
Set the named environment variable securely before running this command; do
not pass the key itself as an argument. Then select the provider on a voice
run with `--brain byok:<provider>:<model>`. To delete the stored key, run
`howl byok-key remove <provider>`.

### Audio file (no microphone)

Add `--voice-file <AUDIO>` to `--voice`. Use up to 30 seconds of
16 kHz mono signed 16-bit little-endian PCM, either in a RIFF/WAV file or as
headerless PCM. Convert only if the recording is not already in this format:

```powershell
ffmpeg -i .\recording.wav -ar 16000 -ac 1 -c:a pcm_s16le .\click-save.wav
& "$env:LOCALAPPDATA\Programs\HowlPC\howl.exe" --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15" --voice-file .\click-save.wav
```

The file is decoded locally without opening the microphone. The transcript
uses the same speech resolver and safety checks as console push-to-talk.
When stdin and stdout are interactive terminals, Howl prompts for approval
before running a sensitive action. Redirected input cannot approve an action.

To replay a saved skill, say “run skill quick save” for a skill named
`quick_save`. Select the skill file with `--skills <PATH>` if needed. Say
“run skill fill form with user as Alex” to supply a parameter; repeat
“with <parameter> as <value>” for each value. Say the replay request on its
own. If it matches more than one skill or set of values, Howl asks you
to rephrase without running anything.

## CPU measurement

One run on a Windows Server 2022 VM (Intel Xeon Platinum 8559C, CPU only),
not on a low-end PC and not with a microphone. The same 16 WAV files (eight
commands, two Windows SAPI voices) were fed in 100 ms chunks at real-time
pace, three times, under a 4 GB Windows job-object commit cap.

| Model (CPU runtime) | First nonempty partial, median [range] | Partial coverage | Decode RTF | Peak working set | Model files | WER |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Small English 0.15 (Vosk 0.3.45) | 793 [719–1,054] ms | 48/48 | 0.341 | 175.2 MiB | 67.6 MiB | 0/156 (0%) |

First-partial latency starts at playback of a warm recognizer. Decode
real-time factor (RTF) divides time spent in recognition calls by recorded
audio time, excluding playback waits and model startup. WER is word edit
distance divided by reference words. These are synthetic, quiet commands on
one host, not a human-speech accuracy study or a test of a 4 GB PC. The
sherpa-onnx models this run also covered were removed with that backend.

## Smoke tests

The workspace tests cover the streaming contract with a scripted decoder and
never load Vosk. To smoke-test Vosk without a microphone, convert the upstream
[test.wav](https://github.com/alphacep/vosk-api/blob/master/python/example/test.wav)
to raw 16 kHz mono signed 16-bit little-endian PCM. Set `VOSK_DLL` and
`VOSK_MODEL` to the same local paths as above and `VOSK_TEST_PCM` to the PCM
file. Run `cargo test --locked --test voice decodes_vosk_sample_offline -- --ignored`.

To check phrase biasing, record “click delete” in the same PCM format, set
`VOSK_COMMAND_PCM` to it, and run
`cargo test --locked --test voice vosk_hears_an_on_screen_command_with_phrase_bias -- --ignored`.

## Spoken confirmation

When Howl asks before an action, `voice::confirm::hear_answer` turns the final
transcript into yes or no by fixed rules, not a model. Only a transcript made
entirely of clear yes phrases ("yes", "yeah", "yep", "go ahead", "do it",
"confirm", optionally with "please") approves. Silence, unavailable voice, a
question, a mixed answer such as "yes, no wait", an unrecognised word or any
other speech is no. Partial transcripts never answer.
