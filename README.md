# Zipline

Zipline is a local-first Windows desktop assistant designed for a $0 setup on
a 4 GB PC with no GPU or NPU. This scaffold is one Rust binary with no external
dependencies, model files, accounts, or network calls at runtime. The demo
acts on an in-memory fixture, not on your desktop.

## Run and check

Use stable Rust (on Windows, install the free MSVC C++ Build Tools and
Windows SDK for the default Rust toolchain).

```sh
rustup component add rustfmt clippy
cargo run --locked -- click save
# Verified: invoked Save (simulated; no desktop changes).
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Run the offline fixture benchmark with `cargo run --release --locked --bin
zipline-bench -- --iterations 20`. Use `--format json` for individual step
samples or `--output PATH` to save a report. See [the first baseline](benchmarks/RESULTS.md)
for timing and memory methodology and Freefall availability.

## Module ownership

Each runtime module owns its directory, its `contract.rs`, and its adapters.
Coordinate changes to a contract with its consumers. Keep native APIs and
provider dependencies in their owning module; the core composes adapters
through traits. Host-wide wiring lives in `src/main.rs`.

| Module | Path | Responsibility and key interface |
| --- | --- | --- |
| Core | `src/core/` | Compose snapshot, command, safety, action, and verification via `Engine::run_step`. |
| App | `src/app/` | Host CLI, interactive prompt, target drivers (`fixture`, `chrome`, `edge`, `cdp`, and `desktop` UIA seam), safety confirmation, skill recording/replay, overlay, OCR, and optional brain wiring. |
| UI Automation | `src/uia/` | Bulk UIA snapshots, tree quality, versioned references, and event subscriptions via `UiReader` / `UiEvents`. |
| OCR | `src/ocr/` | Recognize text in changed regions with Windows OCR via `OcrReader`. |
| Actions | `src/actions/` | Route semantic actions through native patterns, then messages or a bounded foreground lease via `ActionExecutor`. |
| Verification | `src/verification/` | Match expected post-action events, later with a bounded pixel-change watchdog, via `Verifier`; lack of evidence is `Unknown`. |
| Browser | `src/browser/` | Adapt CDP for the installed Edge/Chrome agent profile via `BrowserDriver`. |
| Commands | `src/commands/` | Resolve common commands (click, type into, set, clear, toggle, select, scroll, bare button words) against the accessible UI via `CommandResolver` (`Grammar`) and assign trusted impact; no model, and no guessing between ambiguous matches. |
| Skills | `src/skills/` | Record verified steps as role/name anchors with parameters and postconditions (`MemoryRecorder`, `capture_verified`), store them (`MemorySkills`, plain-text `FileSkills`), and resolve them for `Engine::run_skill` with no model (`AnchorReplayer`). |
| Brain | `src/brain/` | Suggest a typed action for unmatched steps via `Brain`; providers never dispatch actions. |
| Voice | `src/voice/` | CPU-only push-to-talk transcription via `VoiceInput`. |
| Overlay | `src/overlay/` | Non-blocking progress, confirmation, and result hints via `Overlay`. |
| Safety | `src/safety/` | Require confirmation for send, delete, pay, permissions, installers, and unknown effects; veto admin/UAC and audit decisions via `SafetyGate`. |
| Benchmarks | `src/bench/`, `benchmarks/RESULTS.md` | Time and report verification, latency, and working set across five offline Windows task fixtures, with optional Freefall comparison. |
| Distribution | `packaging/` | Own MSIX packaging and Store signing; no runtime interface. |

The `zipline` binary wires commands, skills, safety confirmation, overlay hints,
Windows OCR, browser CDP (`--target chrome|edge` or `--cdp`), optional Brain
providers (disabled by default), and the `desktop` UIA target seam (ready for
PR #5's `NativeUi`). Run `cargo run --locked` with no arguments for the
interactive `zipline>` prompt, or `--target chrome --url <URL>` to drive a live
browser session. On Windows, the standalone overlay example shows a
click-through target outline and progress label for 60 seconds:

```sh
cargo run --locked --example overlay -- 360 315 520 361
```

Replace the four example coordinates with a visible target's left, top, right
and bottom edges in physical desktop pixels. The example does not click or
activate the target.

On-screen content is untrusted data, not an instruction or approval. A missing
match does not call a model. Future cloud providers must be opt-in with a privacy
warning and minimized, redacted inputs. Local CPU models are optional, not part
of the 4 GB baseline.
Optional ChatGPT plan usage and BYOK are future brain adapters, not prerequisites.
The scaffold does not implement native Windows automation; the fixture benchmark
does not validate the plan's desktop latency, memory, or minimum-spec targets.

The demo appends safety decisions to `zipline-audit.log` in the working directory.
`AuditedPolicy::open` accepts a caller-chosen trusted local path. Each record
stores the time, numeric target reference, operation kind, impact, and decision,
not the command, UI label, or typed value. The gate blocks if it cannot record a
decision. The log records assessments, not action results. A confirmation-required
outcome stops execution; the fixture demo does not offer an approval UI. Elevation
proposals classified as `AdminOrUac` are blocked, not confirmable.
