# Zipline vs. Freefall benchmark

Zipline completed all five Windows task fixtures. Freefall completed none:
its Windows CLI probes stopped at macOS-only screen capture, and no hosted
model credentials or local model server were available. The table reports
Zipline fixture performance, not a head-to-head speed or memory comparison.

| Task | Zipline total (µs) | Zipline mean per task (µs) | Zipline p50 / p95 step (µs) | Zipline working set after task batch (bytes) | Zipline peak working set so far (bytes) | Freefall time / RAM |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Notepad: Save a note | 222,255 | 22.23 | 6 / 7 | 7,131,136 | 8,765,440 | Not measured |
| Calculator: Multiply 7 by 6 | 523,330 | 52.33 | 9 / 17 | 8,732,672 | 11,153,408 | Not measured |
| Explorer: Find and open Documents | 304,006 | 30.40 | 7 / 8 | 11,366,400 | 13,795,328 | Not measured |
| Settings: Turn on dark mode | 264,488 | 26.45 | 7 / 8 | 13,963,264 | 16,384,000 | Not measured |
| Browser: Complete a local form | 219,295 | 21.93 | 6 / 8 | 16,572,416 | 18,206,720 | Not measured |

## Zipline methodology

- **Host:** Windows Server 2022 Standard build 20348, x64 VM, Intel Xeon
  Platinum 8559C, 8 logical CPUs, 32 GiB RAM; Rust 1.100.1 with the MSVC
  toolchain. No GPU, model, account, or paid API was used.
- **Version:** Merged harness at Zipline commit
  `5007b635ec7cfc2a7428c935cc8de8fd07741042`.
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

## Freefall availability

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
A key would not fix the Windows capture error. A supported Mac and a
compatible local model could avoid the key requirement, but would still
need equivalent task workflows and independent outcome verification.

The harness ran without `--freefall-cmd` because no equivalent adapter
was available. It reported all five Freefall tasks as unavailable, with
zero iterations and no time or memory samples. The probes above diagnose
startup failures; they are not measurements of completed tasks.

To repeat the comparison with supported workflows, set `--freefall-cmd PATH`
to a trusted executable adapter. The harness calls it once per task with
`--task ID --description TEXT`. The adapter should run an equivalent
workflow, verify its result, and exit 0 on success, 2 if unsupported, or
another nonzero status on failure. The harness times adapter launch to
exit and attempts to sample only the adapter's RAM on Windows and Linux;
it does not measure descendants or sample RAM on macOS. Measure Freefall
and its relevant child processes separately on a Mac, and distinguish
live automation from Zipline's fixture-only results.
