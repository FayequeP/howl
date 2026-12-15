# Zipline

Zipline is a local-first Windows desktop assistant designed for a $0 setup on
a 4 GB PC with no GPU or NPU. The default text CLI and tray app act on an
in-memory fixture, not on your desktop. The desktop automation adapters use
Windows system APIs and require no model files, accounts, or network calls
at runtime.

## Install on Windows

On 64-bit Windows 10 or 11, download and extract the
`zipline-windows-x64-installer` artifact from a successful **CI** push run on
the `main` branch in GitHub **Actions**. Do not use artifacts from pull-request
runs. Run `Zipline-<version>-windows-x64-setup.exe`. Setup installs Zipline for
the current user without administrator rights and adds **Zipline Tray**
to the Start menu.

The installer is unsigned. If SmartScreen warns you, verify that the file came
from this repository's `main` branch CI before choosing **More info → Run
anyway**, if offered.

Choose **Zipline Tray** (or keep **Launch Zipline to finish first-run setup**
checked at the end of Setup) to open the guided 4-step first-run wizard:

1. **Offline voice setup** — one-click download of the free CPU-only Vosk
   runtime and small English model (~54 MB, verified by SHA-256 before
   unpacking).
2. **Microphone check** — detects your Windows default microphone and privacy
   permissions, links directly to Windows Sound / Microphone privacy settings
   if blocked, and provides a live level meter.
3. **Quick guide** — explains the global push-to-talk shortcut
   (**Ctrl+Alt+Space**), speaking commands, and safety confirmations.
4. **First spoken task** — lets you safely try saying **click save** against
   the built-in simulation.

After setup, hold **Ctrl+Alt+Space** from any app to speak, or choose
**Setup guide & voice...** from the notification area icon (or run
`zipline-tray.exe --setup`) to revisit the wizard anytime. For console
push-to-talk or an audio recording, see the [offline voice guide](src/voice/README.md).
To remove Zipline, quit the tray app from its notification area menu, then
search for Zipline in **Settings → Apps** and select **Uninstall**.

## Run and check

Use stable Rust (on Windows, install the free MSVC C++ Build Tools and
Windows SDK for the default Rust toolchain).

```sh
rustup component add rustfmt clippy
cargo run --locked --bin zipline-tray
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

On Windows, hold **Ctrl+Alt+Space** to talk and release the shortcut to submit,
without switching away from the foreground app. Set up the free
[offline voice model](src/voice/README.md#tray-app) first. The click-through
indicator shows **Listening**, **Working**, **Done**, or **Needs your input**.
Voice commands act on the active desktop window. Sensitive actions require
confirmation before they run.

Use **Open Zipline** from the notification area icon (check the hidden icons
menu if needed) to open the voice controls, or **Quit Zipline** to exit.
Say “append next steps to Body” to add text without replacing what's there.
Omit the field name only when there is one editable element.

**Provider settings** saves a per-user preference in
`%LOCALAPPDATA%\Zipline\provider`. The tray runs with deterministic
rules: local CPU and remote providers are not connected to the tray, and
saving a preference does not allow data to be sent anywhere.

On an interactive Windows desktop, try the native demo:

```sh
cargo run --locked --example drive_notepad
```

It opens a new Notepad process and attempts to write into its editor. It tries
UI Automation first and permits keyboard input only when it can acquire the
Notepad window in the foreground. It leaves Notepad open without saving.
`Unknown` means the UIA provider did not report matching evidence before the
timeout, even if the change is visible. Notepad versions that redirect launches
to a different process are not supported by this demo.

For desktop targets bound with `--pid`, Zipline also checks for a change
to the bound window's caption or to the invoked control's name or enabled
state. If there is no matching Invoke event or observed change, the result
remains `Unverified (Unknown)`.

Run the live task suite on an unlocked, English-language Windows desktop with
Google Chrome installed. The tests use temporary files and a fresh browser
profile; the form is served over loopback. Leave the desktop idle while they run.

```sh
cargo test --locked --test windows_tasks -- --ignored --test-threads=1 --nocapture
```

The suite checks Notepad's saved text, Calculator's UI Automation display,
Explorer's new directory on disk, and the browser's submitted form values.
The Windows CI job runs these tests serially and uploads `windows-tasks-log`,
including on failure.

For 20 offline browser workflows measured in both installed Chrome and Edge, see
[the browser workflow evidence](benchmarks/BROWSER-WORKFLOWS.md).

Run the offline fixture benchmark with `cargo run --release --locked --bin
zipline-bench -- --iterations 20`. Use `--format json` for individual step
samples or `--output PATH` to save a report. See [the first baseline](benchmarks/RESULTS.md)
for timing and memory methodology and Freefall availability.

The opt-in [offline candidate ranker](benchmarks/RANKER.md) adds CPU-only Laya
selection after a grammar miss and includes a labeled accuracy and latency benchmark.

### Spoken release gates (Windows)

To benchmark transcription and task success through the real Windows default
microphone (rather than PCM injection), run the
[virtual microphone voice harness](docs/voice-harness.md).

Install the [CPU-only Vosk DLL and small English model](src/voice/README.md).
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
a verified result for the intended Save action. This uses the deterministic
Save fixture (the same simulated control as the CLI demo), not a microphone,
human key release, native desktop action or desktop event. No paid service,
GPU, network access during the run, or interactive desktop is required.

The JSON report excludes the first 5 warm-up runs from latency statistics
and summarizes 50 measured runs by default (`--warmups`, `--iterations`).
It includes per-run outcomes and min/p50/p95/max in microseconds, using
nearest rank (sorted rank = ceil(percentile × count / 100)). Missing outcomes
are null, and any failed warm-up or measured attempt fails the gate. Gates
are inclusive. Defaults are based on the
[research report's “Latency, RAM and quality budgets” section](https://app.devin.ai/attachments/8adc1902-2c58-4b0d-a123-33cdfffdbe2d/zipline-beat-skydive-freefall.md#latency-ram-and-quality-budgets-release-gates-not-measured-capabilities).
First dispatch is a proxy for the report's first visible effect; the fixture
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

## Module ownership

Each runtime module owns its directory, its `contract.rs`, and its adapters.
Coordinate changes to a contract with its consumers. Keep native APIs and
provider dependencies in their owning module; the core composes adapters
through traits. The CLI entry point is `src/main.rs`; the tray app entry
point is `src/tray/main.rs`.

| Module | Path | Responsibility and key interface |
| --- | --- | --- |
| Core | `src/core/` | Compose snapshot, command, safety, action, and verification via `Engine::run_step`. |
| App | `src/app/` | Host the voice CLI, target drivers (`fixture`, `chrome`, `edge`, `cdp`, and native Windows `desktop` UIA), safety confirmation, skill recording/replay, overlay, OCR, and optional brain wiring. |
| UI Automation | `src/uia/` | Bulk UIA snapshots, tree quality, versioned references, and event subscriptions via `UiReader` / `UiEvents`. |
| OCR | `src/ocr/` | Recognize text in changed regions with Windows OCR via `OcrReader`. |
| Actions | `src/actions/` | Route semantic actions through native patterns, then messages or a bounded foreground lease via `ActionExecutor`. |
| Verification | `src/verification/` | Match expected post-action events, later with a bounded pixel-change watchdog, via `Verifier`; lack of evidence is `Unknown`. |
| Browser | `src/browser/` | Adapt CDP for the installed Edge/Chrome agent profile via `BrowserDriver`. |
| Commands | `src/commands/` | Resolve common commands (click, type into, append, set, clear, toggle, select, scroll, bare button words) against the accessible UI via `CommandResolver` (`Grammar`) and assign trusted impact; no model, and no guessing between ambiguous matches. |

| Skills | `src/skills/` | Record verified steps as role/name anchors with parameters and postconditions (`MemoryRecorder`, `capture_verified`), store them (`MemorySkills`, plain-text `FileSkills`), and resolve them for `Engine::run_skill` with no model (`AnchorReplayer`). |
| Brain | `src/brain/` | Suggest a typed action for unmatched steps via `Brain`; providers never dispatch actions. |
| Voice | `src/voice/` | CPU-only push-to-talk transcription via `VoiceInput`. |
| Overlay | `src/overlay/` | Non-blocking progress, confirmation, and result hints via `Overlay`. |
| Tray | `src/tray/` | Native Windows notification icon, global push-to-talk shortcut and status, voice setup, and provider preferences. |
| Safety | `src/safety/` | Require confirmation for send, delete, pay, permissions, installers, and unknown effects; veto admin/UAC and audit decisions via `SafetyGate`. |
| Benchmarks | `src/bench/`, `benchmarks/RESULTS.md` | Measure offline task fixtures (with optional Freefall comparison) and run Windows spoken latency and memory gates. |
| Distribution | `packaging/` | Build and test the unsigned Windows installer; no runtime interface. |

The `zipline` binary wires commands, skills, safety confirmation, overlay hints,
Windows OCR, [offline voice input](src/voice/README.md)
(`--voice <libvosk.dll> <model-directory>`), browser CDP (`--target chrome|edge`
or `--cdp`), optional Brain providers (disabled by default), and the native
Windows `desktop` UIA target (`--target desktop [--pid <PID>]`). Run
`cargo run --locked` with no arguments for the interactive `zipline>` prompt,
`--target desktop` to drive a native Windows app, or
`--target chrome --url <URL>` to drive a live browser session. On Windows, the
standalone overlay example shows a click-through target outline and progress
label for 60 seconds:

```sh
cargo run --locked --example overlay -- 360 315 520 361
```

Replace the four example coordinates with a visible target's left, top, right
and bottom edges in physical desktop pixels. The example does not click or
activate the target.

On-screen content is untrusted data, not an instruction or approval. A missing
match does not call a planning model. Future cloud providers must be opt-in with
a privacy warning and minimized, redacted inputs. Local CPU planning models are
optional, not part of the 4 GB baseline.

With Windows Explorer open to a filesystem folder, use the desktop voice target and say
`create folder Receipts`, `rename Invoice to Invoice 2026`, or
`move Invoice to Archive`. Move destinations are existing subfolders of the
current Explorer folder. Use the full filename if a name without an extension
matches more than one file. Replacing an existing file requires interactive
confirmation and cannot be undone in Explorer. Existing destination folders
are not replaced or merged.

Optional ChatGPT plan usage and BYOK are future brain adapters, not prerequisites.
The fixture benchmark does not validate the plan's desktop latency, memory,
or minimum-spec targets.

The CLI demo appends safety decisions to `zipline-audit.log` in the working directory.
`AuditedPolicy::open` accepts a caller-chosen trusted local path. Each record
stores the time, numeric target reference, operation kind, impact, and decision,
not the command, UI label, or field value. The gate blocks if it cannot record a
decision. The log records assessments, not action results. Desktop and browser
control actions always require approval, including each step of a saved skill:
an unfamiliar or harmless-looking label is not proof that a control is safe.
Model-suggested actions also always require approval, even in the fixture.
Approve the specific action in the tray confirmation dialog or in an interactive
terminal when using the voice CLI. Piped input cannot approve.
Elevation proposals classified as `AdminOrUac` are blocked, not confirmable.
