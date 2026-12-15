# Zipline benchmark

Host: windows x86_64

| Task | Runner | Status | Iterations | Steps | Total (µs) | p50 step (µs) | p95 step (µs) | Max step (µs) | Working set before (bytes) | Working set (bytes) | Peak working set (bytes) |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Notepad: Save a note | zipline | completed | 20 | 80 | 499 | 6 | 9 | 42 | 3481600 | 3555328 | 3555328 |
| Calculator: Multiply 7 by 6 | zipline | completed | 20 | 80 | 871 | 8 | 9 | 20 | 3559424 | 3579904 | 3579904 |
| Explorer: Find and open Documents | zipline | completed | 20 | 80 | 485 | 6 | 7 | 10 | 3579904 | 3588096 | 3588096 |
| Settings: Turn on dark mode | zipline | completed | 20 | 80 | 500 | 6 | 7 | 11 | 3588096 | 3596288 | 3596288 |
| Browser: Complete a local form | zipline | completed | 20 | 80 | 449 | 6 | 8 | 13 | 3670016 | 3686400 | 3686400 |
| Notepad: Save a note | freefall | unavailable: No offline adapter configured; upstream Freefall requires macOS | 0 | 0 | — | — | — | — | — | — | — |
| Calculator: Multiply 7 by 6 | freefall | unavailable: No offline adapter configured; upstream Freefall requires macOS | 0 | 0 | — | — | — | — | — | — | — |
| Explorer: Find and open Documents | freefall | unavailable: No offline adapter configured; upstream Freefall requires macOS | 0 | 0 | — | — | — | — | — | — | — |
| Settings: Turn on dark mode | freefall | unavailable: No offline adapter configured; upstream Freefall requires macOS | 0 | 0 | — | — | — | — | — | — | — |
| Browser: Complete a local form | freefall | unavailable: No offline adapter configured; upstream Freefall requires macOS | 0 | 0 | — | — | — | — | — | — | — |

## Methodology

- **Host:** Windows Server 2022 Standard (build 20348), x64 VM, Intel Xeon
  Platinum 8559C, 8 logical CPUs, 32 GiB RAM. The harness uses no GPU, model,
  account, or paid API. This is not a 4 GB machine or a minimum-spec validation.
- **Run:** `cargo run --release --bin zipline-bench -- --iterations 20 --output benchmarks/RESULTS.md`.
  Each task ran 20 times in one process, four steps per iteration. The total
  is for all 20 iterations and includes per-step fixture setup. Step timings
  cover `Engine::run_step` from reading the snapshot through verifying the
  fixture event. p50 and p95 use nearest rank across all 80 step samples for
  the task. Use `--format json` for individual samples.
- **Scope:** These are in-memory snapshots and simulated events, not live app
  automation. For example, the browser fixture uses “Newsletter updates” and
  “Finish” for a local-only form; “Subscribe” and “Submit” would require
  confirmation under the production grammar and safety policy. The benchmark
  does not write files, launch the target apps, or send form data.
- **RAM:** Windows `Get-Process` samples the benchmark process before and
  after each task's iterations, outside the timed interval. Peak working set
  is the process high-water mark since launch, not a per-task or per-step
  peak. These measurements exclude PowerShell and the target applications.

## Freefall comparison

[Upstream Freefall](https://github.com/walidboulanouar/freefall) requires macOS
14 or later. Its no-key demo is a scripted dry run, not an equivalent Windows
task run. No Freefall measurements or speed ratios were reported for this VM.

To run a comparison when an equivalent offline setup is available, pass
`--freefall-cmd PATH` to a trusted adapter executable (not a shell command).
The harness invokes it once per task with `--task ID --description TEXT`.
The adapter must map that task to an equivalent app workflow, verify the
stated result, and exit with code 0 on success, 2 if unsupported, or another
nonzero code on failure. The harness records adapter launch-to-exit time and
attempts to sample the adapter process's RAM on supported hosts (Windows and
Linux). It does not measure the adapter's individual steps or descendants.
No adapter is run by default; no paid or cloud provider is configured by the
harness.

### macOS cloud run: Freefall no-key demo and Zipline fixtures

Freefall's offline demo ran successfully on macOS, including real screen
capture. It replayed one fixed script (say, move, click, type, done) without
posting input. It does not use the prompt or screenshot to choose actions,
and `--live` rejects scripted providers. The five Zipline workflows therefore
have **no equivalent run in the upstream no-key demo**, not zero-second or
failed Freefall runs.

| Task | Zipline Windows mean (µs), PR #13 | Zipline macOS median of means (min–max), µs | Freefall macOS no-key demo |
| --- | ---: | ---: | --- |
| Notepad: Save a note | 22.23 | 8.97 (8.17–9.26) | Not supported |
| Calculator: Multiply 7 by 6 | 52.33 | 19.05 (17.94–19.30) | Not supported |
| Explorer: Find and open Documents | 30.40 | 11.21 (10.65–13.81) | Not supported |
| Settings: Turn on dark mode | 26.45 | 11.73 (11.25–12.08) | Not supported |
| Browser: Complete a local form | 21.93 | 10.14 (9.99–11.57) | Not supported |

The Windows column uses the separate 10,000-iteration measurements in
[PR #13](https://github.com/FayequeP/zipline/pull/13), not the 20-iteration
run above. The macOS column uses five release-binary runs, each with 10,000
iterations per task and four verified fixture steps per iteration. Each mean
is the batch wall time divided by 10,000, excluding process startup and
report output. These tasks use simulated snapshots and events on both hosts.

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
- **Zipline:** commit `7dbaa9e8579cfd0379031ac38638306dfd8f4652`, Rust 1.99.0.
  The harness does not sample task RAM on macOS; the table reports peak RSS
  over the whole binary invocation. The Windows per-batch peaks in PR #13
  are also process high-water marks, not isolated task measurements.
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
