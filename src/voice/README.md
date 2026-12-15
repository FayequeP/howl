# Offline voice input

The Windows console demo supports two offline CPU recognizers. **Vosk is
recommended for short commands** based on the measurements below; sherpa-onnx
Zipformer is available with `--voice-sherpa`. Neither needs an account, API
key, or GPU.

## Guided setup (recommended)

Launch **Zipline Tray** (`cargo run --locked --bin zipline-tray -- --setup`, or
automatically on first run after installing). Step 1 downloads the official
CPU-only Vosk 0.3.45 Windows runtime and small English model into
`%LOCALAPPDATA%\Zipline\voice`, verifies both SHA-256 checksums before
unpacking, and lets you test your microphone and try your first spoken command.

## Tray app

For manual tray setup, place `libvosk.dll` and its companion DLLs directly under
`%LOCALAPPDATA%\Zipline\voice`, next to the extracted model directory
`vosk-model-small-en-us-0.15`. If your profile path contains non-ASCII
characters, move the model to an ASCII path and set `VOSK_MODEL` to its
full directory path. Set `VOSK_DLL` to the full path of a trusted
`libvosk.dll` if you keep the runtime somewhere else. Each setting overrides
only its own path. Set the variables before starting Zipline Tray; if it's
already running, quit it from the tray menu and restart it.

Once voice is installed, start Zipline Tray and hold **Ctrl+Alt+Space**. The
model loads on first use; wait for **Listening** before speaking, then release
the shortcut. Subsequent holds reuse the loaded model until you quit Zipline.
If voice or your microphone isn't working, choose **Setup guide & voice...**
from the tray menu to repair it. Without a microphone, use
`--voice-file <path>` with `--voice` in the console.

## Console demo

### Vosk (recommended)

On x64 Windows, extract the free
[Vosk 0.3.45 Windows release](https://github.com/alphacep/vosk-api/releases/tag/v0.3.45)
and [`vosk-model-small-en-us-0.15`](https://alphacephei.com/vosk/models).
Run from an interactive Windows console on the active desktop, replacing the
paths with the local files:

```powershell
cargo run --locked --release -- --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15"
```

### sherpa-onnx Zipformer (optional)

Extract the
[sherpa-onnx v1.13.8 x64 Windows CPU runtime](https://github.com/k2-fsa/sherpa-onnx/releases/download/v1.13.8/sherpa-onnx-v1.13.8-win-x64-shared-MT-Release.tar.bz2).
From the [English Zipformer 2023-06-26 model](https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-en-2023-06-26/tree/main),
download `tokens.txt` and the three `*-epoch-99-avg-1-chunk-16-left-64.int8.onnx`
files (encoder, decoder, joiner) into one directory. The supported DLL is
`lib\sherpa-onnx-c-api.dll` from the runtime archive; the version is pinned
because the native config layout is version-specific.

```powershell
cargo run --locked --release -- --voice-sherpa "C:\sherpa\lib\sherpa-onnx-c-api.dll" "C:\sherpa\model"
```

For either recognizer, keep the runtime DLLs together and use only trusted
runtime and model files. Zipline loads the selected DLL as native code. If the
runtime cannot open a model under a path with non-ASCII characters, try an
ASCII path. Missing assets, malformed Zipformer token tables, and obvious
Zipformer model download errors produce a diagnostic and point back to typed
input.

### Push-to-talk

After the prompt appears, hold **Space**, say “Um, could you tap the Save button,
please?”, and release **Space**. You don't need to say an exact command.
Press **Esc** to cancel without submitting. Each run listens for one utterance,
for at most 30 seconds. The Windows default microphone must be enabled and
accessible to desktop apps. Audio stays in memory and transcription is
offline. With Vosk, recognition prefers command words and the names on
screen, so a short command such as “click delete” is not heard as a
similar-sounding phrase; other speech, and text you dictate after “type,”
“set” or “search,” uses open vocabulary. After you release **Space**, the app prints what it heard. While you speak, changing
hypotheses can start command resolution.
Only the final transcript can trigger actions through the app's safety and
verification path. The examples use the simulated fixture; pass a supported
`--target` to use voice with a live app instead.

The speech resolver understands common variants like “launch,” “tap,” and
“look up.” When an explicit target shows up in the accessible UI, it can
also recover one small spelling error in a longer label if there is no tie.
For example, “click the blue Send button” can match an accessible label
“Blue Send”; Zipline does not infer colors that aren't in the accessible name.
Join steps with “and” or “then”; after text or a search query, use “then” or
“and then” so a plain “and” stays part of what you said. Later steps stop if an
earlier step can't be verified or requires confirmation. “Look up” fills a
visible accessible Search field; it doesn't launch a browser or submit a query
on its own.

An optional local decision model such as Laya could implement
`LocalSpeechFallback` for what the offline rules miss. Its suggestion must
still resolve through the exact grammar and pass the usual safety and
verification steps. No decision-model runtime or weights are included, and
the fallback is off by default. The app's separate, opt-in `--brain` provider
can be used on unmatched clauses; a remote provider receives redacted text
and element names, never audio.
On Windows, store a BYOK key with `zipline byok-key set <provider> <ENV_VAR>`.
Set the named environment variable securely before running this command; do
not pass the key itself as an argument. Then select the provider on a voice
run with `--brain byok:<provider>:<model>`. To delete the stored key, run
`zipline byok-key remove <provider>`.

### Audio file (no microphone)

Add `--voice-file <AUDIO>` to either console recognizer. Use up to 30 seconds of
16 kHz mono signed 16-bit little-endian PCM, either in a RIFF/WAV file or as
headerless PCM. Convert only if the recording is not already in this format:

```powershell
ffmpeg -i .\recording.wav -ar 16000 -ac 1 -c:a pcm_s16le .\click-save.wav
& "$env:LOCALAPPDATA\Programs\Zipline\zipline.exe" --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15" --voice-file .\click-save.wav
```

The file is decoded locally without opening the microphone. The transcript
uses the same speech resolver and safety checks as console push-to-talk.
When stdin and stdout are interactive terminals, Zipline prompts for approval
before running a sensitive action. Redirected input cannot approve an action.

To replay a saved skill, say “run skill quick save” for a skill named
`quick_save`. Select the skill file with `--skills <PATH>` if needed. Say
“run skill fill form with user as Alex” to supply a parameter; repeat
“with <parameter> as <value>” for each value. Say the replay request on its
own. If it matches more than one skill or set of values, Zipline asks you
to rephrase without running anything.

## CPU benchmark

Windows Server 2022, Intel Xeon Platinum 8559C, CPU only. We fed the same
16 WAV files (eight commands, two Windows SAPI voices) in 100 ms chunks at
real-time pace, three times per engine. Each process had a 4 GB Windows
job-object commit cap. Sizes are extracted model files needed at runtime,
excluding the recognizer DLLs and optional model variants.

| Model (CPU runtime) | First nonempty partial, median [range] | Partial coverage | Decode RTF ↓ | Peak working set | Model files | WER ↓ |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Small English 0.15 (Vosk 0.3.45) | 793 [719–1,054] ms | 48/48 | 0.341 | 175.2 MiB | 67.6 MiB | 0/156 (0%) |
| 20M Feb 2023 int8 (sherpa-onnx 1.13.8) | 1,265 [810–2,111] ms | 36/48 | 0.043 | 106.5 MiB | 41.6 MiB | 117/156 (75.0%) |
| Jun 2023 int8, with silence padding (sherpa-onnx 1.13.8) | 922 [921–959] ms | 48/48 | 0.099 | 155.3 MiB | 69.3 MiB | 18/156 (11.5%) |

First-partial latency starts at playback of a warm recognizer and omits
clips with no partial from the median. Decode real-time factor (RTF) divides
time spent in recognition calls by recorded audio time, excluding playback
waits and model startup. WER is word edit distance divided by reference words.
Vosk produced earlier partials and fewer command word errors on this corpus.
The optional June Zipformer was faster to decode once audio reached it but
still less accurate on this corpus. These are synthetic, quiet commands on
one host, not a human-speech accuracy study or a test of an entire 4 GB PC.

## Smoke tests

CI tests the streaming contract and missing-model behavior without downloading
native assets. To smoke-test Vosk without a microphone, convert the upstream
[test.wav](https://github.com/alphacep/vosk-api/blob/master/python/example/test.wav)
to raw 16 kHz mono signed 16-bit little-endian PCM. Set `VOSK_DLL` and
`VOSK_MODEL` to the same local paths as above and `VOSK_TEST_PCM` to the PCM
file. Run `cargo test --locked --test voice decodes_vosk_sample_offline -- --ignored`.

For Zipformer, set `SHERPA_DLL` and `SHERPA_MODEL` to the paths above and
`SHERPA_TEST_PCM` to raw 16 kHz mono signed 16-bit little-endian PCM of
“open calculator” (tested with the Windows SAPI David voice). Run
`cargo test --locked --test voice streams_zipformer_command_offline -- --ignored`.

To check phrase biasing, record “click delete” in the same PCM format, set
`VOSK_COMMAND_PCM` to it, and run
`cargo test --locked --test voice vosk_hears_an_on_screen_command_with_phrase_bias -- --ignored`.
