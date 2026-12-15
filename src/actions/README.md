# Actions

Two executors carry out actions:

- [`ActionExecutor`](contract.rs) acts on one UI Automation element: invoke, set or
  append text, toggle, select, scroll. It uses the element's pattern first and real
  input only under a 250 ms foreground lease.
- [`DesktopExecutor`](desktop.rs) acts on a top-level window: press a key or chord,
  open an app, switch to a window, wait for a window. `NativeDesktop` runs these
  on Windows; `FixtureDesktop` simulates them in memory for tests.

## Window-level actions

A window is named by a `WindowRef` (handle, process and thread) or a `WindowQuery`
(title and/or process). A query must match exactly one visible app window; several
matches fail as `Ambiguous` with the candidates, so the caller can pick one. A
`WindowRef` whose window closed, was hidden, or whose handle now belongs to
another thread fails as `StaleWindow`. References and queries share one window
policy (`is_target_window`): the desktop, the taskbar and other shell windows,
cloaked, tool and non-activating windows, and every window of Zipline's own process
(such as its confirmation dialog) are never listed, and a reference to one fails as
`NotAppWindow`. Windows are listed with `EnumWindows`; a failed scan is an error or,
inside a wait or a press report, no evidence, never a short list. Refusals and impossible requests are
errors. An action that ran is reported with what was observed, and
`DesktopReport::verification` turns that into `Verified` or `Unknown`.

| Action | What it does | Evidence in the report | `Verified` when |
|---|---|---|---|
| `Press` | Sends one key or chord to the named window under the foreground lease. The window stays in front. | Window-level changes within 1 s: target closed, a window of its process or owned by it opened, its title changed, the foreground moved. | Any change was seen. Typing, Tab and arrows change nothing at this level and report `Unknown`. A slow dialog (a cold Save As took over 1 s in CI) can appear after the report: follow with `Wait`. |
| `Open` | Launches a program by name or absolute `.exe` path, never elevated, and waits up to the timeout for its window. | The window and how it was attributed: the launched process, the program's name (launcher stubs), or an existing window reused. A new window tied to the launch by neither process nor name is never returned as its window; it is listed in `unattributed`. | A window was attributed. |
| `SwitchTo` | Restores the window if minimized and asks Windows to bring it to the front. | The foreground window afterwards. | The target, or a window it owns, is in front. |
| `Wait` | Polls for a matching window to appear, for none to match, or for one window to close; at most 60 s. | Whether it happened, the window involved, and the time taken. | The condition held. A timeout is an observed negative: `met: false`. |

### Rules the adapter enforces

- Keys go only to the named window. Before input, the window must be resolved, not
  minimized, enabled (a window behind a modal dialog is disabled: target the dialog),
  and in front within the lease. The user must not be holding Ctrl, Shift, Alt,
  Windows or a mouse button. If Windows accepts only part of a chord, the remaining
  key releases are sent so no modifier stays held.
- Every keyboard and mouse event this layer sends carries `SYNTHETIC_INPUT_TAG` in
  `dwExtraInfo`, so a low-level hook can tell Zipline's input from the user's with
  `is_synthetic_input`.
- A key press does not restore the previous foreground window: queued input cannot
  be recalled, and a dialog the keys opened should stay in front.
- Chords hold Ctrl, Shift and Alt only. The Windows key and desktop-wide shortcuts
  (Alt+Tab, Alt+Esc, Ctrl+Esc, Ctrl+Shift+Esc, Ctrl+Alt+Delete) are refused, since
  they do not go to the target window.
- App names are letters, digits, spaces, `.`, `-` and `_`. They resolve
  through App Paths, then System32, the Windows directory and absolute `PATH`
  entries, never the current directory, so a URL, document or command line cannot pass
  as an app. Paths must be absolute `.exe` files. No arguments are passed.

## What a safety classifier needs to know

The adapter knows the key and window, not what the key means to the app. Classify
from the chord, the target window's title, class and process, and the app's state.

**Press**

- *Not routine:*
  - **Alt+F4, Ctrl+W, Ctrl+F4, Escape.** They close a window or tab, or cancel a
    dialog. An app with unsaved work may prompt or discard it.
  - **Delete, Shift+Delete, Backspace, Ctrl+X.** They delete the selection. In
    Explorer, Delete recycles files and Shift+Delete deletes them permanently.
  - **Enter, Space or Alt+<letter> on a dialog.** They press the default or focused
    button, which may be OK on "Delete these files?", Send, Pay, Install or Replace.
    Treat any key into a window of class `#32770` (a standard dialog) or a titled
    confirmation as the button it would press, which the adapter cannot name.
  - **Ctrl+Enter, Alt+S in mail and chat.** These send messages.
  - **Ctrl+S.** It overwrites the file; on a new document it opens Save As.
  - **Ctrl+P.** It can print.
  - **F5 and Ctrl+R.** In browsers they reload and can resubmit a form.
  - **Ctrl+Z and Ctrl+Y.** They change content and are not always reversible.
- *Routine:* Tab, Shift+Tab, arrows, Home, End, Page Up and Down, Ctrl+F, Ctrl+C,
  Ctrl+A, F1. Selection keys (Ctrl+A) only become risky with the key that follows.
- Input to a window running as administrator is dropped silently by Windows. The
  report then shows no change (`Unknown`), not an error.
- The adapter checks focus and held keys but not who owns the window. Keys into
  a terminal, Run dialog, PowerShell or a browser address bar run what is typed.
  Treat those targets as not routine.

**Open**

- Opening a viewer or editor is routine. Opening a shell or admin tool (`cmd`,
  `powershell`, `pwsh`, `wt`, `regedit`, `mmc`, `taskmgr`,
  `control`), an installer, or an unknown path is not.
- Programs that need elevation fail with `LaunchFailed`; the adapter never elevates.
  A UAC prompt or "run as administrator" must stay blocked upstream.
- `Attribution::Reused` and `ProcessName` are weaker evidence than `LaunchedProcess`.
  Windows in `unattributed` are not evidence of the launch at all.
  Verify the title before acting further.

**SwitchTo**

- Changes only which window is in front. It is routine, but a later key press goes to
  this window, so classify that press against it.

**Wait**

- Has no side effects and is always routine. A wait that timed out did not happen;
  do not continue as if it had.

## Not covered yet

Double click, right click, drag and menus need element positions. Opening a Start-menu
app by display name ("Calculator", "Visual Studio Code") or passing arguments are not
supported.
