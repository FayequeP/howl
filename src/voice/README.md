# Offline voice input

On x64 Windows, extract the free [Vosk 0.3.45 Windows release](https://github.com/alphacep/vosk-api/releases/tag/v0.3.45)
and the [small English model `vosk-model-small-en-us-0.15`](https://alphacephei.com/vosk/models).
Keep the runtime DLLs together in their extracted directory and use only a
trusted release: the app loads the supplied DLL as native code. If Vosk cannot
open the model from a path containing non-ASCII characters, move the model to
an ASCII path.

## Tray app

For the tray app, place `libvosk.dll` and its companion DLLs directly under
`%LOCALAPPDATA%\Zipline\voice`, next to the extracted model directory
`vosk-model-small-en-us-0.15`. If your profile path contains non-ASCII
characters, move the model to an ASCII path and set `VOSK_MODEL` to its
full directory path. Set `VOSK_DLL` to the full path of a trusted
`libvosk.dll` if you keep the runtime somewhere else. Each setting overrides
only its own path. Set the variables before starting Zipline Tray; if it's
already running, quit it from the tray menu and restart it.

There is no automatic download. Start Zipline Tray and hold
**Ctrl+Alt+Space**. The model loads on first use; wait for
**Listening** before speaking, then release the shortcut. Subsequent holds
reuse the loaded model until you quit Zipline. Without a working model or
microphone, use **Type instead** in the tray menu.

## Console demo

Run from an interactive Windows console on the active desktop, replacing the
paths with the local files:

```powershell
cargo run --locked --release -- --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15"
```

After the prompt appears, hold **Space**, say “click save,” and release **Space**.
Press **Esc** to cancel without submitting. Each run listens for one utterance,
for at most 30 seconds. The Windows default microphone must be enabled and
accessible to desktop apps. Audio stays in memory; the app neither records
files nor makes network requests. While you speak, changing hypotheses can
start command resolution. Only the final transcript is sent through the
normal command, safety, and verification path. The demo only simulates
clicking Save; it does not control your desktop.

The recommended model is Apache 2.0, about 40 MB on disk. Vosk documents
[about 300 MB of runtime memory](https://alphacephei.com/vosk/models) for
small models. This adapter uses the CPU API, a fixed-size set of audio buffers,
and no second model. Those figures are not a measurement of total Windows
memory use. CI tests streaming and push-to-talk with simulated audio and
recognition, without downloading the runtime or model.

To smoke-test the real recognizer without a microphone, convert the upstream
[test.wav](https://github.com/alphacep/vosk-api/blob/master/python/example/test.wav)
to raw 16 kHz mono signed 16-bit little-endian PCM. Set `VOSK_DLL` and
`VOSK_MODEL` to the same local paths as above and `VOSK_TEST_PCM` to the PCM
file. Run `cargo test --locked --test voice decodes_vosk_sample_offline -- --ignored`.
