# Fixture benchmark baseline

Read this first:

- These numbers time Zipline's command matching and engine loop against
  hand-written, in-memory lists of control names. No app is opened, nothing is
  clicked or typed, and no file or setting changes. The fixture names
  (Notepad, Calculator and so on) are labels, not the apps.
- They say nothing about live desktop automation, the tray app, voice, or
  minimum hardware. The Windows host was a 32 GiB server VM; the
  macOS timings come from a 16 GiB VM.
- **There is no comparison with Freefall.** Freefall never ran any of these
  tasks: on Windows it exited at screen capture, and on macOS only its
  scripted demo ran. The Freefall notes below record why.

## Windows: fixture timings

| Fixture (no app is opened) | Total (µs) | Mean per iteration (µs) | p50 / p95 step (µs) | Working set after batch (bytes) | Peak working set so far (bytes) |
| --- | ---: | ---: | ---: | ---: | ---: |
| "Notepad: Save a note" | 222,255 | 22.23 | 6 / 7 | 7,131,136 | 8,765,440 |
| "Calculator: Multiply 7 by 6" | 523,330 | 52.33 | 9 / 17 | 8,732,672 | 11,153,408 |
| "Explorer: Find and open Documents" | 304,006 | 30.40 | 7 / 8 | 11,366,400 | 13,795,328 |
| "Settings: Turn on dark mode" | 264,488 | 26.45 | 7 / 8 | 13,963,264 | 16,384,000 |
| "Browser: Complete a local form" | 219,295 | 21.93 | 6 / 8 | 16,572,416 | 18,206,720 |

### Methodology

- **Host:** Windows Server 2022 Standard build 20348, x64 VM, Intel Xeon
  Platinum 8559C, 8 logical CPUs, 32 GiB RAM; Rust 1.100.1 with the MSVC
  toolchain. No GPU, model, account, or paid API was used.
- **Version:** The run recorded commit
  `5007b635ec7cfc2a7428c935cc8de8fd07741042`. That ID is not in the history
  of `main`; it is reachable only from old `devin/*` branches. `57e6611` on
  `main` has the identical tree.
- **Command:** `cargo run --release --locked --bin zipline-bench -- --iterations 10000 --format json --output ../zipline-freefall-results.json`
  from the Zipline checkout. One process ran the five tasks in table order,
  10,000 iterations per task and four steps per iteration. All 200,000 steps
  reported `Completed(Verified)`.
- **Time:** The harness uses Rust's monotonic `Instant`. Total is elapsed wall
  time for the 10,000 iterations of a task, including fixture setup; mean is
  total divided by 10,000. Step p50/p95 are nearest-rank percentiles across
  40,000 `Engine::run_step` samples per task, from reading a snapshot through
  verifying a simulated event. Compilation, process launch, RAM sampling
  and report serialization are outside the timed region.
- **RAM:** Windows `Get-Process` samples `WorkingSet64` and
  `PeakWorkingSet64` before and after each task batch. The peak is the
  benchmark process's high-water mark since launch, not an isolated per-task
  peak. Earlier batches and retained step samples contribute to it. These
  values exclude the PowerShell sampler and target apps.
- **Scope:** Zipline uses in-memory snapshots and simulated events. It does
  not launch the apps, write files, change the desktop theme, or send form
  data. These numbers do not measure live desktop automation or validate
  minimum machine requirements.

### Why there is no Freefall result on Windows

Installed [upstream Freefall](https://github.com/walidboulanouar/freefall/tree/dc2e9f454c8125ddbcc7c9828c68d53159d7dcc0)
with `python -m pip install .` on the same host (Python 3.13.12).
Its Python CLI installs on Windows, but its desktop automation requires
macOS 14 or later. For each of the five descriptions in
[`src/bench/tasks.rs`](../src/bench/tasks.rs), ran:

```text
freefall run --dry-run --provider openrouter:google/gemini-3.1-flash-lite --decider local --text "<task description>"
```

All five probes exited with code 2 and
`capture unavailable: No module named 'Quartz'`, before any model request.
The same capture error occurred with the no-key scripted demo
(`freefall run --provider fake:demo --decider local --text "show me a dry run"`).
Adding `--live` for the demo was rejected:
`refusing --live: fake:demo is a scripted model that does not look at the screen, so it runs in dry-run only. Pick a real model for --live.`

**Without API keys, none of the five tasks could run with a hosted planner.**
`freefall doctor` found no keys for OpenRouter, OpenAI, Anthropic or Gemini
and no running Ollama, LM Studio or vLLM server. A separate, local check of
the OpenRouter adapter's request headers (no network call) raised
`ProviderError: no OpenRouter API key (set OPENROUTER_API_KEY)`.
A key would not fix the Windows capture error.

The harness ran without `--freefall-cmd` because no equivalent adapter
was available. It reported all five Freefall tasks as unavailable, with
zero iterations and no time or memory samples. The probes above diagnose
startup failures; they are not measurements of completed tasks.

To make a comparison with supported workflows, set `--freefall-cmd PATH`
to a trusted executable adapter. The harness calls it once per task with
`--task ID --description TEXT`. The adapter should run an equivalent
workflow, verify its result, and exit 0 on success, 2 if unsupported, or
another nonzero status on failure. The harness times adapter launch to
exit and attempts to sample only the adapter's RAM on Windows and Linux;
it does not measure descendants or sample RAM on macOS. Measure Freefall
and its relevant child processes separately on a Mac, and distinguish
live automation from Zipline's fixture-only results.

## macOS: the same fixtures, and Freefall's scripted demo

Freefall's offline demo ran successfully on macOS, including real screen
capture. It replayed one fixed script (say, move, click, type, done) without
posting input. It does not use the prompt or screenshot to choose actions,
and `--live` rejects scripted providers. The five fixtures therefore have
**no equivalent Freefall run**.

| Fixture (no app is opened) | Windows mean (µs) | macOS median of means (min–max), µs |
| --- | ---: | ---: |
| "Notepad: Save a note" | 22.23 | 8.97 (8.17–9.26) |
| "Calculator: Multiply 7 by 6" | 52.33 | 19.05 (17.94–19.30) |
| "Explorer: Find and open Documents" | 30.40 | 11.21 (10.65–13.81) |
| "Settings: Turn on dark mode" | 26.45 | 11.73 (11.25–12.08) |
| "Browser: Complete a local form" | 21.93 | 10.14 (9.99–11.57) |

The Windows column repeats the 10,000-iteration means from the Windows
table above. The macOS column uses five release-binary runs, each with 10,000
iterations per task and four verified fixture steps per iteration. Each mean
is the batch wall time divided by 10,000, excluding process startup and
report output. These tasks use simulated snapshots and events on both hosts.

The next table puts two different workloads side by side. It is not a speed or
memory comparison.

| macOS process workload | Runs | Wall time, median (min–max) | Peak RSS, median (min–max) |
| --- | ---: | ---: | ---: |
| Freefall CLI: one scripted dry run with screen capture | 5 | 0.37 s (0.31–0.56) | 89.50 MiB (89.41–89.70) |
| Zipline CLI: full five-task fixture suite, 50,000 iterations total | 5 | 0.61 s (0.59–0.63) | 16.69 MiB (16.67–16.70) |

- **Host:** macOS 26.6.2 (25G83), arm64 VM, virtual Apple M4 Pro,
  12 logical CPUs, 16 GiB RAM. The Windows comparison used a different
  OS, CPU and RAM configuration.
- **Freefall:** [commit `c1bfb38`](https://github.com/walidboulanouar/freefall/tree/c1bfb38e422251cf3b04aecb8d99c80aa6b8e3dc),
  Python 3.12.15, PyObjC Quartz and ScreenCaptureKit 13.1. The demo used
  ScreenCaptureKit on a 1600×1200 display at 1×, downscaled to 1280×960,
  with the default 4 fps cap. All five timed runs captured a frame and reported
  `done` after one turn and five commands. That verifies demo execution,
  not completion of a desktop task. The initial `make brain-only` install
  took 9.36 s (one sample, package cache not controlled; no Swift app build).
  Zipline has no matched install or startup-only measurement here.
- **Zipline:** recorded as commit `7dbaa9e8579cfd0379031ac38638306dfd8f4652`,
  which is not in the history of `main` either; `49df565` on `main` has the
  identical tree. Rust 1.99.0.
  The harness does not sample task RAM on macOS; the table reports peak RSS
  over the whole binary invocation. The Windows per-batch peaks above are
  also process high-water marks, not isolated task measurements.
- **Process measurement:** macOS `/usr/bin/time -l` measured launch to exit
  and maximum resident set size (bytes, converted to MiB). The Freefall
  sample includes Python import, capture setup, scripted dispatch and teardown;
  the Zipline sample includes startup, all five batches and report output.
  These are different workloads and neither measures live task completion;
  no head-to-head speed or RAM ratio is implied.
- **Untested:** OpenRouter live workflows require an API key, which was not
  available. No compatible local model server was configured. A local model
  could remove the key requirement, but a live comparison would still need
  equivalent workflows and independent verification of each result on both agents.

From the Zipline checkout, with the pinned Freefall checkout next to it:

```sh
(cd ../freefall && make brain-only)
sh benchmarks/freefall-demo.sh ../freefall

cargo build --release --locked --bin zipline-bench
for run in 1 2 3 4 5; do
    /usr/bin/time -l target/release/zipline-bench --iterations 10000
done
```
