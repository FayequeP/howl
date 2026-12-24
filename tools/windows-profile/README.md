# Windows resource profiler

Measures the memory, CPU time and elapsed time of Howl **and every process it
starts**, on a Windows PC you control. It is a developer tool: it runs only when
you start it, nothing in Howl calls it, and it sends nothing anywhere.

Needs 64-bit Python 3.11 or newer and nothing else. Reports can be made on any
system.

## Measure

Quit Howl first. A second copy hands over to the running one and exits, and the
profiler would measure only that. Then, from the repository root in PowerShell:

```powershell
$tool = 'tools\windows-profile\windows_profile.py'
$out = "$env:TEMP\howl-profile"; mkdir $out -Force | Out-Null
$tray = "$env:LOCALAPPDATA\Programs\Howl\howl-tray.exe"

# The tray stays open, so say when to close it.
python $tool run --label baseline --out $out\b1.json --stop-after 900 -- $tray

# A runner ends by itself. Reaching --timeout is a failure (exit code 124).
python $tool run --label baseline --out $out\b2.json --timeout 3600 -- path\to\runner.exe its arguments
```

`run` passes on the program's exit code. Its output goes to your terminal and
is not kept. Everything the program started is closed when the run ends,
**including apps Howl opened**, so use disposable documents and accounts.

## Say what happened, separately

The profiler does not know whether a task worked. Whatever checks the real
result writes one JSON line per attempt to a trials file:

```json
{"label":"baseline","case":"T01","state":"cold","ended_unix_ms":1766400009000,"verified":true}
{"label":"baseline","case":"T01","state":"warm","started_unix_ms":1766400020000,"ended_unix_ms":1766400023500,"verified":false}
{"label":"baseline","case":"idle-loaded","state":"idle","started_unix_ms":1766400060000,"ended_unix_ms":1766400120000}
```

| Field | Meaning |
|---|---|
| `label` | The label of the session it ran in. |
| `case` | Task id. Use the same id on both sides of a comparison. |
| `state` | `cold`, `warm`, `after_idle`, `no_model`, `unknown` or `idle`, see below. |
| `started_unix_ms`, `ended_unix_ms` | UTC milliseconds, from the same PC. Leave out the start to count from the launch of the program. In PowerShell: `[DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()`. An end of `null`, with no start, is an attempt that nobody timed. |
| `verified` | `true` only when the end state was checked and is right. `false` for anything else, `null` when nobody checked. Not used for `idle`. |
| `model_expected` | Optional. `true` when the program that ran the attempt saw the model load in it. If no sample in its window shows a model process, its CPU and memory are then unknown. |

Write a line for **every** attempt, including refusals, timeouts and failed
set-ups. Keep safety controls in their own trials file, and give scripted,
rules-only and live-model runs different labels. For the 50-task suite,
`howl-bench tasks --trials` writes these lines and does all of that, see
[its README](../../benchmarks/windows-tasks/README.md#measure-memory-and-cpu-too).

| State | When to use it |
|---|---|
| `cold` | Howl was just started and the model has not run in this session yet. Start a new session for every cold attempt. Windows may still have the model file in its cache; only a restart of the PC rules that out. |
| `warm` | The model is loaded from an earlier task in the same session. |
| `after_idle` | The model ran earlier in this session, was released after about 5 minutes without use, and has to load again. Howl stops its process then and later starts a new one. That is not a cold run. |
| `no_model` | The model was not loaded before the attempt and not for it either: a scripted or rules-only run, or a command the fixed rules did alone. |
| `unknown` | Nobody can say, for one because the model stopped without having been idle. Always a problem. |
| `idle` | Nothing was asked. Measure one window with the model loaded and one after it was released. |

The report checks these labels only against when a model process ran. A `cold` or
`after_idle` attempt must have one in its window, and a `no_model` attempt must not
start one. An `after_idle` attempt marked `model_expected` also needs the earlier
model process to have stayed for at least four minutes after the last model attempt
ended; a sample showing it gone sooner contradicts an idle release. A gap between
samples is not evidence of an early exit. If a process is running when an attempt
starts, the report cannot tell `warm` from `after_idle`: older Howl builds unload the
model but keep its process.

## Report

```powershell
python $tool report (Get-ChildItem $out\*.json).FullName --trials $out\trials.jsonl --baseline baseline
```

- Failures stay in "Verified x/y" and never enter the times. "CPU s per
  verified" is the CPU of **all** attempts divided by the verified ones.
- p95 is a nearest rank. Below 20 verified runs it is just the slowest run, and
  the report says so. For a tail estimate collect well over 20 per state.
- With `--baseline`, each case is compared with itself in the same state, and
  the median of those ratios is shown. Cases that only one side completed are
  listed as lost or gained. This follows the grades alone. A case that passed on
  one side and has an ungraded attempt but no pass on the other is a problem,
  not a loss or gain. Not being measured never makes a case lost.
- "–" means unknown, not zero. "Unmeasured" counts attempts without CPU and
  memory: no session covered them, more than one did, or no Howl process, or no
  model process where one was expected, was seen. A runner whose program name
  does not start with `howl` is such a case.
- A label with an unmeasured attempt shows no p50, p95 or max: the missing ones
  may be the slow ones.
- **Problems** lists those attempts, a label the samples contradict, cases that
  ran on one side only, and a PC clock that moved. The exit code is then 1, and no
  ratios are shown. Fix the trial rather than quoting the numbers.
- Sessions with the same label must not overlap in time, on one PC or two.

For a fair comparison: same PC, release builds, power plan and sampling
interval; nothing else running; alternate the sides (baseline, new, baseline,
new); at least 5 runs per case and side. First run the same build under two
labels. The difference you see there is noise, and a smaller one is not a result.

## What the numbers mean

- **Howl** is `howl*.exe` and `llama-server.exe` together. Speech recognition
  and spoken replies run inside `howl-tray.exe`, so they are included but cannot
  be shown apart. To see their cost, compare the same session with voice off.
- **Other apps** are any other program started during the run, such as an app
  Howl opened or a test fixture. They count only in the Sessions table.
- **WS** (working set) is memory in RAM, added up over processes and sampled.
  It includes the model file's mapped pages, which the other two memory columns
  leave out. Pages shared between processes are counted more than once.
- **Private WS** leaves out shared and mapped pages. "–" means this Windows is
  older than the September 2023 update that added it.
- **Commit** is private memory promised to the processes. "Peak commit, all"
  is tracked by Windows itself and misses no spike, but includes other apps.
- **CPU** adds up all cores and includes processes that already exited. "Not
  attributed" is CPU of processes too short-lived for any sample to see.

Not included: work Windows or another app does on Howl's behalf (audio service,
UI Automation inside the target app), apps started through Explorer or as
packaged apps, GPU, disk and battery.

A spike shorter than the sampling interval (100 ms) can be missed, and Windows
counts CPU time in steps of about 16 ms, so do not read much into attempts
shorter than a second. "Fewest samples" shows how well the shortest was covered, and
"Longest gap" the longest time without a sample around any attempt.

Attempts are placed by the PC's clock and samples by a timer. "Clock drift" is the
most the two moved apart in a session. More than one sampling interval is a problem.
Below that, a start or an end can be off by the drift and a millisecond or two of
rounding; Python before 3.13 reads the clock in steps of up to about 16 ms.

## What is stored

A session file holds the label, a random id, start time, sampling interval,
Windows build, CPU count, RAM size, exit code, and the numbers above, split only
into `howl`, `model` and `other`. It never holds the command, paths, program or
window names, output, user name or computer name. Ids must be short and without
spaces, so a sentence cannot end up in one; do not put private words in them.
Fields the report does not know are ignored and never printed.

## Test

```powershell
cd tools\windows-profile
python -B -m unittest test_report test_windows
```

`test_windows` measures programs with known memory, CPU and exit codes, and is
skipped outside Windows. CI runs both on Windows.
