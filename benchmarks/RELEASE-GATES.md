# Spoken release gates (Windows)

`zipline-bench release-gates` replays a recorded clip to the real Vosk
recognizer at real-time pace and times how long after the last spoken sample a
simulated Save button is dispatched and verified.

Read this first:

- It does not use a microphone, a key release, a real app or a desktop event.
  Only the speech recognition is real.
- It is not run in CI.
- The repository's own recorded result fails both latency gates when the whole
  clip is replayed (842 to 847 ms at p95 against 500 and 800 ms). It passes
  only when the simulated release is placed 150 ms after speech ends. See the
  voice replay table in [the memory-capped measurements](low-spec/README.md).
- That result came from a 32 GiB server VM, not a low-end PC.

## Run it

Install the [CPU-only Vosk DLL and small English model](../src/voice/README.md).
Record or locally synthesize the phrase **click save** as headerless 16 kHz
mono signed 16-bit little-endian PCM (up to 30 seconds). Mark the 1-based
index of the final spoken sample in your editor, not the end of any trailing
silence. For a clip trimmed exactly to the speech endpoint, use the PCM file
size in bytes divided by two. Keep the same recording, endpoint and Vosk model
when comparing builds.

```powershell
cargo run --release --locked --bin zipline-bench -- release-gates `
  --vosk-dll 'C:\vosk\libvosk.dll' --vosk-model 'C:\vosk\vosk-model-small-en-us-0.15' `
  --pcm .\click-save.pcm --last-spoken-sample 13359 --output .\release-gates.json
```

Replace `13359` with your marked sample index. The harness streams audio in
100 ms chunks through the real push-to-talk front end and Vosk. It releases at
the end of the file by default, or at a 1-based `--release-sample` between the
marked speech endpoint and the end of the file. Audio after that sample is not
fed to the decoder. The schema v2 report separates speech-to-release (including
any scheduled trailing silence) from release-to-dispatch and release-to-verified.
The original speech-to-action gates still include both phases. The speech
timestamp is calculated from the marked sample on the real-time replay clock,
independent of when the decoder gets the chunk. The action endpoints are
entry into the action executor and the Engine returning
a verified result for the intended Save action. This uses a simulated
Save control, not a microphone, human key release, native desktop action or
desktop event. No paid service,
GPU, network access during the run, or interactive desktop is required.

The JSON report excludes the first 5 warm-up runs from latency statistics
and summarizes 50 measured runs by default (`--warmups`, `--iterations`).
It includes per-run outcomes and min/p50/p95/max in microseconds, using
nearest rank (sorted rank = ceil(percentile × count / 100)). Missing outcomes
are null, and any failed warm-up or measured attempt fails the gate. Gates
are inclusive. The default thresholds came from a planning document that is
not in this repository; treat them as targets, not as measured or justified
budgets. First dispatch stands in for the first visible effect; the fixture
does not measure when an app presents that effect. The 360 MiB baseline is
applied to peak working set without OCR; the 450 MiB runtime-tree cap is
applied to this benchmark's single-process private commit, not measured
across a live desktop process tree. Override the defaults as needed:

| Gate | Default | Override |
| --- | ---: | --- |
| Last speech to dispatch p95 | 500 ms | `--dispatch-p95-us` |
| Last speech to verified p95 | 800 ms | `--verified-p95-us` |
| Process peak resident working set | 360 MiB | `--peak-working-set-bytes` |
| Process peak private committed bytes | 450 MiB | `--peak-private-bytes` |

Windows process peaks cover the benchmark executable's lifetime, including
model load and warm-ups; private bytes measure commit, not resident RAM.
Exit code 0 means all gates passed, and 1 means one failed or the benchmark
could not run. A gate failure still emits the JSON report.
