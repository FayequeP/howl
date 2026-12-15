# Windows memory-capped measurements

Read this first:

- This is not a low-spec PC. Every number here comes from an 8-CPU, 32 GiB
  Windows Server VM. The "4 GiB" figure is a commit cap on Zipline's own
  process tree, which the processes never approach; Windows and the other apps
  are outside it. Nothing has been measured on a 4 GB machine.
- Most rows in the installer table used a typed CLI mode that has since been
  removed, with installers built from commits that predate the current
  confirmation policy. They are kept as a historical record and cannot be
  reproduced from `main`.
- The adapter rows call the Windows adapter directly, below command parsing
  and confirmation. They are not timings of the tray or the voice CLI.
- The voice replay rows use real speech recognition joined to a simulated
  button, and the full-clip rows fail the latency gates.

## Reproduce the adapter and voice rows

Run this on an idle, unlocked Windows desktop with 64-bit Python 3.11+. See
[the installer recipe](../../packaging/README.md) to build and smoke-test the
installer. For the voice replay also build
`cargo build --release --locked --bin zipline-bench`. Source the CPU-only
[Vosk 0.3.45 DLL and small English 0.15 model](../../src/voice/README.md).

From the repository root in PowerShell, using an existing evidence directory:

```powershell
$bench = (Resolve-Path benchmarks/low-spec).Path
$out = (Resolve-Path .git/low-spec).Path
$dll = "$out\vosk-win64-0.3.45\libvosk.dll"
$model = "$out\vosk-model-small-en-us-0.15"
cargo build --release --locked --example low_spec_uia
python -B "$bench\measure.py" --uia-adapter target/release/examples/low_spec_uia.exe --output "$out\current\desktop.json" --voice-dll $dll --voice-model $model
```

Current live CLI actions require interactive approval. Start Zipline in a
real terminal with `--target desktop --pid <fixture PID>` and a configured
voice backend. Speak the command or supply `--voice-file`, and approve in
the terminal to exercise the full CLI flow. Piped input cannot approve a
live action. For unattended
timings, the example exercises the PID-bound Windows adapter below the CLI
gate, with the same 4 GiB job cap, no verification flags, and independently
logged WinForms side effects. It does not measure command parsing, approval,
or human response time. Other rows still use the installed binaries.

To reproduce the historical unattended CLI measurements, use the corresponding
pre-approval installers with `--legacy-cli-actions` instead of `--uia-adapter`.
That mode also runs cold Chrome (requires Chrome installed); each run uses a
fresh profile and checks that the loopback server received the query.
Add `--browser-only --browser-iterations 50` to repeat only Chrome. The script
writes per-attempt results even if a workload returns nonzero.

To check event delivery independently, run `desktop_fixture.ps1 -Evidence
<log path>` from Windows PowerShell and, in another terminal, run
`cargo test --release --locked --test uia_event_probe -- --ignored --nocapture`.
The probe registers the same Invoke event at desktop, window and button
scope before calling Invoke. Check the fixture log for `clicked:apply`.
Repeat with `wpf_fixture.ps1` instead of `desktop_fixture.ps1` for the
positive event-delivery control. Close each fixture before starting the next.

Generate the voice input once for both builds (or supply a fixed equivalent
recording), and keep the PCM and Vosk files outside Git:

```powershell
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
$s.SelectVoice('Microsoft David Desktop')
$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000,[System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,[System.Speech.AudioFormat.AudioChannel]::Mono)
$s.SetOutputToWaveFile("$out\click-save.wav", $fmt)
$s.Speak('click save')
$s.Dispose()
ffmpeg -hide_banner -loglevel error -y -i "$out\click-save.wav" -f s16le "$out\click-save.pcm"
ffmpeg -hide_banner -i "$out\click-save.wav" -af silencedetect=noise=-38dB:d=0.1 -f null NUL
$exe = (Resolve-Path target/release/zipline-bench.exe).Path
python -B "$bench\job_probe.py" --timeout 120 --cwd $out -- $exe release-gates --vosk-dll $dll --vosk-model $model --pcm "$out\click-save.pcm" --last-spoken-sample 11512 --output "$out\voice-eof.json"
python -B "$bench\job_probe.py" --timeout 120 --cwd $out -- $exe release-gates --vosk-dll $dll --vosk-model $model --pcm "$out\click-save.pcm" --last-spoken-sample 11512 --release-sample 13912 --output "$out\voice-release.json"
```

The measured PCM contained 24,480 samples, with speech ending at 11,512
and simulated release at 13,912 (150 ms later). Re-mark the end of speech for
a separately generated clip. On the baseline `2918bd8`, which has no release flag, use
the same PCM trimmed to 13,912 samples for the short-tail comparison. The EOF
benchmark can exit nonzero on its latency gates; keep its JSON.

## Test boundary

Windows Server 2022 x64 build 20348.5622, Xeon Platinum 8559C, 8 logical CPUs,
virtual display only and no waveform input device. The harness starts
Zipline suspended and assigns it to a **4 GiB job-wide commit cap** before any
application code runs; descendants including Chrome inherit the cap.
Windows and the test harness are outside the cap, so this is not a physically
4 GiB machine. Working set and private bytes are for Zipline; CPU time and
peak commit are for the job. CPU time sums time across cores. The voice
replay uses the real CPU recognizer but a simulated Save control and release;
it does not measure physical microphone or keyboard latency.

## Historical installer measurements (before live approval)

Before is the locally built main installer at `2918bd8`. After is the
locally built patched installer at `0ebf699`, also based on pre-approval
main. `0ebf699` was never merged and is on no branch; the change landed on
`main` in a different form as `fb84408`, so the "after" build cannot be
checked out from a branch. Latencies are measured from process start to
the ready marker (startup, UIA inspect, voice-ready) or exit (actions, OCR,
Chrome). Each desktop action ran 10 times; tray and voice-ready ran 3 times.
The p50/p95 use nearest rank. Memory is the **largest** observed peak, not
steady memory. Arrows show before → after.

| Workload | Passed | p50 / p95 (ms) | Median job CPU (ms) | Peak WS / private / job commit (MiB) |
|---|---:|---:|---:|---:|
| CLI ready | 10/10 → 10/10 | 19 / 24 → 19 / 23 | 31 → 16 | 6.1 / 1.3 / 7.5 → 6.1 / 1.3 / 7.6 |
| Tray, 5 s idle | 3/3 → 3/3 | — | 0 → 0 | 7.2 / 1.4 / 1.4 → 7.2 / 1.4 / 1.4 |
| UIA inspect | 10/10 → 10/10 | 100 / 161 → 91 / 114 | 62 → 62 | 13.7 / 2.8 / 9.0 → 13.6 / 2.8 / 9.0 |
| UIA type | 10/10 → 10/10 | 144 / 153 → 116 / 190 | 62 → 62 | 14.4 / 3.1 / 9.3 → 14.4 / 3.1 / 9.4 |
| UIA search | 0/10 → 10/10 | 2,121 / 2,408 → 130 / 151 | 78 → 70 | 14.5 / 3.2 / 9.4 → 14.5 / 3.1 / 9.3 |
| UIA click | 0/10 → 10/10 | 2,127 / 2,162 → 134 / 159 | 62 → 78 | 14.4 / 3.1 / 9.3 → 14.5 / 3.1 / 9.3 |
| OCR crop | 10/10 → 10/10 | 118 / 165 → 116 / 135 | 31 → 31 | 20.1 / 8.6 / 14.8 → 20.1 / 8.6 / 14.8 |
| Chrome launch + search | 10/10 → 10/10 | 1,202 / 1,736 → 1,132 / 1,197 | 1,430 → 1,508 | 6.9 / 1.5 / 260.8 → 6.8 / 1.5 / 265.2 |
| Installed voice ready | 3/3 → 3/3 | 339 / 350 → 376 / 390 | 375 → 406 | 122.1 / 510.3 / 510.3 → 122.1 / 381.9 / 381.9 |

### Native adapter on the rebased branch

On the same Windows VM and 4 GiB job cap, the release example measured
process start through adapter verification and exit. Each passing run also
had the expected fixture log entry. These are not installer CLI timings
and should not be read as a direct before/after comparison with the rows above.

| Workload | Passed | p50 / p95 (ms) | Median job CPU (ms) | Peak WS / private / job commit (MiB) |
|---|---:|---:|---:|---:|
| UIA type | 10/10 | 128 / 671 | 86 | 12.8 / 2.6 / 8.8 |
| UIA search | 10/10 | 183 / 654 | 62 | 12.5 / 2.6 / 8.8 |
| UIA click | 10/10 | 145 / 399 | 62 | 12.5 / 2.6 / 8.8 |

### Observations

Search and Apply each performed their expected side effect 10/10 on **both**
builds. On main, Zipline subscribed before dispatch using the target window,
`TreeScope_Subtree`, and event 20009 on its MTA automation instance. The
independent MTA probe saw no callback on desktop, window, or button for the
WinForms fixture, despite the fixture logging the click; it received all
three callbacks on a WPF positive control. This rules out Zipline's
runtime-ID filtering as the sole explanation for the measured symptom; it
does not establish why the WinForms provider/proxy did not deliver it.
After a successful background Invoke, Zipline checks for a transition in the
bound window caption or the invoked control's name or enabled state. It does
not treat an unreadable property, focus movement, or arbitrary changes on
other controls as evidence. With no observed transition or matching event the
result remains `Unverified (Unknown)`. A state diff cannot distinguish an
independent change to those same fields, so run the benchmark on an idle
desktop with a fixture that changes only in response to the action.

These small samples are not evidence of a general startup, Chrome, or model
memory improvement. The original baseline saw one undiagnosed Chrome
navigation failure in ten attempts. The matched reruns were 10/10 on each
build; another 50 cold runs on the prior installer with the same CDP patch were 50/50
(1,200 ms p95, 271.9 MiB peak job commit). The original flake did not recur.
Mock CDP regressions cover a rejected request, a disconnected transport and
a successful CDP response containing `Page.navigate.errorText`.

Live voice endpointing was checked in code:
`voice::windows::listen_once` calls `release_and_transcribe` on a Space
key-up; it does not wait for VAD or replay EOF. The VM had no usable mic, so
live latency and accuracy were not measured.

Voice replay (measured before the native fallback rework) used the same Vosk
version/model, source PCM, 4 GiB cap and
5 warm-ups + 50 measured iterations. Times are p95 in milliseconds; total
job CPU includes model loading and warm-ups.

| Build and release point | Verified | Speech → release | Release → dispatch / verified | Speech → dispatch / verified | Job CPU (s) | Peak WS / private / job commit (MiB) |
|---|---:|---:|---:|---:|---:|---:|
| Main, full clip EOF | 50/50 | Not reported | Not reported | 847.2 / 847.2 | 28.6 | 138.8 / 400.5 / 406.7 |
| Patched, same full clip EOF | 50/50 | 811.2 | 31.0 / 31.0 | 842.2 / 842.2 | 27.4 | 138.4 / 400.3 / 406.5 |
| Main, same PCM trimmed to 150 ms tail | 50/50 | Not reported | Not reported | 273.5 / 273.5 | 27.1 | 136.8 / 398.9 / 405.1 |
| Patched, full clip with explicit release at 150 ms | 50/50 | 150.8 | 116.9 / 116.9 | 267.2 / 267.2 | 26.2 | 137.0 / 399.4 / 405.5 |

Both EOF runs failed the two latency gates; both short-tail runs passed all
gates. This separates the simulated hold time from release-to-action
latency. It does not show a Vosk speedup or any change to live endpointing.
