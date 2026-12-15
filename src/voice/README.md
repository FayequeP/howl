# Offline voice input

The Windows console demo supports two offline CPU recognizers. **Vosk is
recommended for short commands** based on the measurements below; sherpa-onnx
Zipformer is available with `--voice-sherpa`. Neither needs an account, API
key, or GPU. The tray command bar and `zipline click save` work without voice
assets.

## Set up Vosk (recommended)

On x64 Windows, extract the free
[Vosk 0.3.45 Windows release](https://github.com/alphacep/vosk-api/releases/tag/v0.3.45)
and [`vosk-model-small-en-us-0.15`](https://alphacephei.com/vosk/models).
Run from an interactive Windows console on the active desktop:

```powershell
cargo run --locked --release -- --voice "C:\vosk\libvosk.dll" "C:\vosk\vosk-model-small-en-us-0.15"
```

## Set up sherpa-onnx Zipformer (optional)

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
ASCII path. Missing assets produce a diagnostic and point back to typed input.

## Push-to-talk

After the prompt appears, hold **Space**, say a command, and release **Space**.
Press **Esc** to cancel without submitting. Each run listens for one utterance,
for at most 30 seconds. The Windows default microphone must be enabled and
accessible to desktop apps. Audio stays in memory; the app neither records
files nor makes network requests. While you speak, changing hypotheses can
start command resolution. Only the final transcript is sent through the
normal command, safety, and verification path. The demo only simulates
clicking Save on a fixture; it does not control your desktop.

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
