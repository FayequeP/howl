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
