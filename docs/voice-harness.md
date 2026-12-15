# Virtual microphone voice harness

Run this on a dedicated x64 Windows desktop or VM with Rust, Windows
PowerShell 5.1, the Microsoft David Desktop SAPI voice, and
[FFmpeg](https://ffmpeg.org/download.html) (`ffmpeg` and `ffprobe` on PATH).
An initial run needs network access for the driver, Vosk and three short
recordings. No account, API key, paid service or GPU is needed.

In an **elevated** Windows PowerShell, install the standalone VB-CABLE
driver (reboot if requested). Then run the harness from the same Windows
audio session. In Windows microphone privacy settings, allow microphone
access for the test account and desktop apps; the harness does not change
privacy settings.

```powershell
.\scripts\voice-harness\install-cable.ps1
.\scripts\voice-harness\run.ps1
```

The runner checks for a unique cable pair, makes **CABLE Output** the default
mic and **CABLE Input** the default playback device, checks the defaults, and
restores both after the test. Use an isolated session: other programs can
still play into the cable while it is the default. Do not switch sound
devices or lock/disconnect the desktop during the test.

The command writes `target/voice-harness.json` (override with
`-ReportPath`). First-run downloads are cached below `target/voice-assets/`
and verified against SHA-256 pins. Rust builds with two jobs; one Vosk small
English model is loaded, one utterance at a time. The report includes the
peak working set of the Rust test process, not total system or build memory.

## What the harness measures

The test plays WAVs on the Windows render endpoint (WinMM `PlaySoundW`).
The driver loops that audio into the Windows default microphone, which is
opened by Zipline's production `Microphone` (WinMM `waveInOpen` with
`WAVE_MAPPER`). The test drives the production `PushToTalk` and Vosk
decoder; it automates press/release instead of synthesizing console
keyboard events. It does not feed source PCM to the recognizer.

The final transcript alone goes to Zipline's actual Grammar, safety policy,
Engine and event verifier. A successful task must dispatch the expected
operation on the expected target and receive `Verified`. The test uses an
isolated UI/action fixture, with a decoy button, so a bad transcript cannot
operate the desktop. This scores the voice-to-verified-action pipeline,
not native UI Automation or foreground push-to-talk hotkeys.

Each of five requests has a clean and a seeded pink-noise variant. The
noise gain targets +10 dB SNR over the clip using FFmpeg RMS measurements
and both signals are scaled equally for headroom. Pink noise is controlled
background interference, not an approximation of any particular room.
The three human speakers are useful probes rather than a representative
accent benchmark.

- **Transcription:** per-request WER and overall micro-averaged WER
  (word-level Levenshtein edits divided by reference words), plus the count
  of exact normalized transcripts. WER may exceed 100%. Words ignore case,
  punctuation and apostrophes.
- **Latency:** report milliseconds from playback completion to final
  transcript and, for a successful task, to verified completion; also
  report release-to-final latency separately. The playback timestamp is
  when the blocking Windows playback call returns, not the last voiced
  sample. The playback-end metrics include the 180 ms post-playback
  capture window and polling; don't compare them directly with the spoken
  release gates' speech-end timing.
- **Task success:** report the intended-action match and engine outcome,
  per case and aggregated. Only the clean “Click Save” control gates the
  live test; the other samples characterize accuracy rather than set
  thresholds.

The hosted Windows CI job tries to provision the driver, then uploads the
live report. It temporarily enables microphone access if the hosted
runner account has explicitly denied it, then restores that setting.
If the driver does not expose both endpoints or a standalone WinMM probe
cannot open the selected microphone at 16 kHz mono PCM, the report
explicitly says `skipped`. If the probe opens the microphone but the
Zipline control fails, that is a test failure, not a skip. The
normal workspace tests always cover scoring without audio hardware.

## Sources and verification

1. **Search:** Compared VB-CABLE against
   [Virtual Audio Pipeline](https://github.com/syams86/Virtual-Audio-Pipeline)
   and [Virtual Audio Driver](https://github.com/VirtualDrivers/Virtual-Audio-Driver).
   VB-CABLE publishes a signed player-to-recorder cable and a donationware
   base driver. The alternative driver documents test-signing caveats.
   Windows SAPI is already available locally; an extra TTS runtime/model
   is unnecessary. GLOBE is a Common Voice-derived corpus with accent
   metadata; Voice Command Sentences adds an Irish speaker and naturally
   recorded desktop commands.
2. **Consult library sources:** Cross-checked
   [windows-rs](https://context7.com/microsoft/windows-rs/llms.txt),
   [Vosk](https://context7.com/alphacep/vosk-api/llms.txt) and
   [AudioDeviceCmdlets](https://context7.com/frgnca/audiodevicecmdlets/llms.txt)
   with the local Rust bindings and the
   [Windows default device API docs](https://learn.microsoft.com/en-us/windows/win32/api/mmdeviceapi/nf-mmdeviceapi-immdeviceenumerator-getdefaultaudioendpoint).
3. **Synthesize:** Use the standalone [VB-CABLE Pack 46](https://vb-audio.com/Cable/),
   [AudioDeviceCmdlets 3.1.0.2](https://www.powershellgallery.com/packages/AudioDeviceCmdlets/3.1.0.2),
   Windows SAPI and Zipline's existing
   [Vosk 0.3.45 and small English model](../src/voice/README.md).
4. **Validate independently ([CoVe](https://aclanthology.org/2024.findings-acl.212/)):**
   Does staging an INF activate the device? On Server 2022, `pnputil`
   staged the package without creating endpoints; the vendor setup
   activated them. Is the Windows render label always what PnP reports?
   No: the MMDevice name was `CABLE Input` while PnP showed `Speakers`.
   Are the accent labels all self-reported? No: the US one is a dataset
   prediction; the manifest separates those sources.
5. **Verify and revise:** Check the actual endpoints, run the live control
   and record real results rather than treating a successful driver install
   as proof of capture. A hosted skip provides no live-audio evidence.

See [recordings.json](../scripts/voice-harness/recordings.json) for pinned
rows, IDs, revisions, hashes and licenses. Audio is fetched and cached,
not committed. The datasets-server row API serves the current revision,
so if the viewer moves to a new revision, an uncached fetch fails closed
rather than silently replacing the pinned clip.

- [MushanW/GLOBE_V3](https://huggingface.co/datasets/MushanW/GLOBE_V3),
  CC0 1.0. The US specimen uses only “Open a terminal” from the longer
  “Open a terminal and execute a program.” The England specimen is intact.
- [Voice Command Sentences](https://huggingface.co/datasets/danielrosehill/Voice-Command-Sentences)
  by Daniel Rosehill, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/):
  “Open the terminal.” (take `20261102T204154Z_4k7q6h`). The harness
  resamples the recordings and adds noise to the labeled noisy variants.

## Local baseline

One live run on an x64 Windows Server 2022 VM, with VB-CABLE Pack 46,
Vosk 0.3.45 and FFmpeg 9.0.2:

| Measure | Result |
| --- | ---: |
| Exact transcripts | 10/10 |
| WER | 0/26 words (0%) |
| Intended tasks verified | 10/10 |
| Playback-end to final / verified, median (range) | 226.5 ms (213–357 ms) |
| Release to final, median (range) | 40 ms (20–174 ms) |
| Harness process peak working set | 146.6 MiB |

The same endpoint setup could enumerate the default microphone with the
test account's mic access denied, but capture failed; allowing it for the
isolated test run let the clean control and all other clips pass. The VM
had more than 4 GB of installed RAM; the working-set result measures the
harness only and is not a whole-machine 4 GB certification.
