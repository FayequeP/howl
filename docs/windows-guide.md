# Howl on Windows: quick start and recovery

For the public beta, [Howl 0.1.2](https://github.com/FayequeP/howl/releases/tag/v0.1.2).
Anything that is only on `main` is named as such under
[Not in this beta](#not-in-this-beta).

**Before you rely on it:** this is an unsigned beta. Its automated tests pass on
Windows Server, but its newest windows have not been checked by hand on a
Windows 10 or 11 desktop. Start with throwaway text, and check results yourself.

## Install

You need 64-bit Windows 10 or 11. Administrator rights, an account and a GPU are
not needed.

1. From the [0.1.2 release page](https://github.com/FayequeP/howl/releases/tag/v0.1.2),
   download `HowlPC-0.1.2-windows-x64-setup.exe` and the `.sha256` file beside it.
2. In PowerShell, in the download folder, run
   `Get-FileHash .\HowlPC-0.1.2-windows-x64-setup.exe`. The hash must match the one
   in the `.sha256` file (capital letters don't matter). If it doesn't, delete
   the download and stop.
3. Run the installer. If Windows warns about an unknown publisher, choose
   **More info → Run anyway**. A work or school PC may not offer that; ask your
   administrator.
4. Untick **Start Howl with Windows** if you don't want it. To add it later, run
   the installer again and tick it. If you leave it ticked, you can switch it off
   and on in Windows [Startup settings](https://support.microsoft.com/en-us/windows/experience/startup-boot/configure-startup-applications-in-windows).

A matching hash shows you have the file that was published. It does not replace a
signature.

## First task: a scratch note

Howl's setup guide opens on first start. Reopen it any time: right-click the wolf
near the clock (check the hidden icons too) and choose **Setup guide & voice...**.
This task needs no AI model, microphone or download, and saves no document.

1. Go to **Step 2 of 7 · Try it** and click **Run demo**. A small window called
   **Howl demo note** opens.
2. **Practice stopping.** Click **Stop** on the bar near the bottom right of the
   screen.
   *Check: the note has no text, and the guide says the demo stopped before it typed.*
3. Click **Run demo** again, then **Go**.
   *Check: the note says `Hello from Howl`, and the guide says `Done`.*
4. Click **Next**. *Check: the note closes.*

The remaining steps cover safety, models and voice. Voice is optional: it downloads
about 54 MB once, then listens on your PC.

## Try it in Notepad

1. Open Notepad with a **new, empty** document and click in it.
2. Tap **Ctrl+Alt+Space**, type this and press Enter:

   ```text
   show me first, type Hello from Howl into Text editor
   ```

3. Howl outlines the text area and waits. Click **Go** within 30 seconds.
   *Check: the document says `Hello from Howl`.*
4. Now send `type Goodbye into Text editor`. This would replace your line, so Howl
   asks first, normally with **Delete this?** Choose **Don't delete**.
   *Check: the document still says `Hello from Howl`.*
5. Close the document without saving.

Automated tests on Windows Server open Notepad and type into it. They don't run
these steps as a whole, including **Go** and **Don't delete**, and nobody has tried
them by hand with the Windows 11 Notepad. If Howl shows anything other than typing
that line, click **Stop** and [report it](#get-help).

## What it can do

| You want to | What you need |
| --- | --- |
| Do one named thing: `click Save`, `type hello into Subject`, `open Notepad` | Nothing more. Built-in rules handle it. |
| Speak instead of typing: hold **Ctrl+Alt+Space**, talk, release | The voice download |
| Do a task with several steps | A model you choose in **Models...** |
| Keep working while it does a task | A model, and an app that allows it (see below) |

Know the limits:

- **English only.** Howl looks for the names of buttons and boxes on screen. Apps
  that don't expose those names may not work. There is no tested list of
  supported apps yet.
- **Multi-step tasks often fail**, especially with the local models. In Howl's
  [simulated tasks](../README.md#lfm3-with-a-dflash2-drafter-opt-in), the default
  local model reached the goal in 6 of 21 runs. Try them on copies.
- **Done** means Howl saw a change, not that the result is what you wanted. If
  Howl says the change was not confirmed, look before you try again. A multi-step
  task that clicked something or pressed a key usually ends **Not confirmed**, since
  Howl sees only that the app responded or a dialog opened. A request for nothing but a
  save to a new file or a close, such as "save this as july.txt and close", ends **Done**
  once Howl has seen the file it saved under the ordered name it typed in the file-name box
  (a name already in the box does not count), with something in it, and the window gone.
  Howl does not know that the app finished writing, and then states its own fact, such as
  "Done: Howl saw the file saved." Clicking a field and then
  typing into it still ends **Done**. After a click Howl may keep looking at the
  window for up to 3 seconds before it ends the task; Stop works meanwhile.
- **Howl has no undo.** Use the app's own undo, such as Ctrl+Z.
- Howl asks before actions it recognizes as send, delete, pay, install or
  permission changes, and refuses admin prompts. It recognizes them from English
  words, so an unusual label can slip past. No answer in 30 seconds means no.

### Not in this beta

- Learning from your corrections. **Notes...** holds only what you write there.
- The optional LFM3 + DFlash2 model setup described in the README. It is on `main`.

## Your screen, and how to stop

**Ordinary commands** try to act without taking over your screen. When that isn't
possible, Howl shows **Howl needs your screen for this** for one second first. If
you use the mouse or keyboard while it works, it pauses for **Continue** or **Stop**.

**Background jobs** never take the pointer, keyboard, focus or clipboard. With a
model on, start a request with `in the background,`. If a step needs your screen, the
job pauses and tells you. It can't resume from there: stop it, then run the task as
an ordinary command. One job runs at a time.

| To stop | Do this |
| --- | --- |
| Everything | Press **Esc twice** within a second, or click **Stop** on the bar |
| Only the background job | Right-click the wolf → **Stop Howl Jr job** |
| Howl itself | Right-click the wolf → **Quit Howl** |

Both Esc presses also reach the app in front. Stopping prevents further steps; it
can't take back one that already happened, so check the app afterwards.

## What stays on your PC

With no cloud model on, your tasks stay on your PC. Howl still goes online for
downloads you start and for a sign-in you start.

| Choice in **Models...** | Where task data goes |
| --- | --- |
| **Off** | Nowhere |
| A listed local model | Stays on this PC. The default needs a download of about 2.2 GB and 3.5 GB of free memory. |
| **Your model server** | To the server address on this PC. Howl can't tell whether that server passes it on; check its settings. |
| ChatGPT, OpenAI-compatible, Anthropic or OpenCode | To that service. Its terms, limits and charges apply. |

On a PC with 8 GB of memory or more, a local model is already selected, but it does
nothing until you download it.

**A cloud model receives** your request, the window's title, its controls and the
text in them, the titles of your other open windows, your notes and your recent
tasks. Some OpenAI, ChatGPT and Anthropic models can also receive a **screenshot of
the window being worked on**. Choose **What is sent?** in **Models...** to see this for
your choice. Close private windows first, and don't use a cloud model on anything
you may not share.

**Saved tasks can send their text too.** If a saved task can't find a button or box,
Howl can ask your chosen model to finish it. With a cloud model on, that request can
include the task's name and saved steps, **including text they type**, even if no step
has run yet. Turn models off before you run a saved task with private text.

**To stop sending:** in **Models...**, choose **Off → Turn models off**. That keeps a
saved key or sign-in. To remove those:

- OpenAI-compatible or Anthropic: **Forget key**. OpenCode: **Sign out**.
- ChatGPT: this beta has no sign-out button. Quit Howl, open **Credential Manager →
  Windows Credentials** and remove every entry that starts with
  `HowlPC/Brain/siwc/`.

### Data Howl keeps

These are in `%LOCALAPPDATA%\HowlPC`. Paste that into File Explorer's address bar to
open it.

| Data | What to know | Remove it |
| --- | --- | --- |
| Activity log, `activity.log` | Hides text Howl types, but can name windows, buttons, files and people | Right-click the wolf → **Clear activity log...** |
| Notes, `notes.json` | Readable text | Clear or delete them in **Notes...** |
| Saved tasks, `skills.txt` | Readable, **including text the task types**. Never save one with a password. | `forget` and the task's name, or the wolf's menu |
| Models and voice, `llm` and `voice` | Downloads | Quit Howl, then delete the folder |

Howl does not save your voice recordings.

## Fix a problem

| Problem | Try |
| --- | --- |
| No wolf icon | Check the hidden icons, then open **Howl** from the Start menu |
| The shortcut does nothing | Another app may use it. Open Howl from the wolf and type there. |
| Howl can't find a button | Use the exact name on screen, with that window in front |
| "A multi-step task needs a model" | Ask for one step at a time, or set up a model |
| No sound from the microphone | **Setup guide & voice...** → Step 6 of 7 |
| Howl is stuck | Press Esc twice, then **Quit Howl**. If that fails, end `howl-tray.exe` in Task Manager. Check your app before trying again. |

**Don't rename or delete the whole `HowlPC` folder to reset Howl.** If you used Howl
when it was called Zipline, files left in `%LOCALAPPDATA%\Zipline` can move into its
place, including an old cloud model choice. There is no tested way to reset Howl and
keep your data.

**Update:** Howl doesn't update itself. Run the installer from a newer
[release](https://github.com/FayequeP/howl/releases); it closes Howl and keeps your
data. Going back to an older version has not been tested.

## Uninstall

1. Open **Settings → Apps → Installed apps** (**Apps & features** on Windows 10),
   find **Howl** and choose [Uninstall](https://support.microsoft.com/en-us/windows/apps/uninstall-or-remove-apps-and-programs-in-windows).
2. If Howl finds saved data, it lists where and asks whether to remove it too. Read
   the list first:
   - **No** (the default) keeps settings, models, logs and sign-ins for a reinstall.
   - **Yes** deletes everything listed: the `HowlPC` data folder, any `Zipline` data
     folder left from Howl's old name, and the saved keys and sign-ins of both. This
     can't be undone.

*Check: **Howl** is gone from the Start menu. If you chose Yes, the `HowlPC` and
`Zipline` folders in `%LOCALAPPDATA%` are gone too.* Files you made in other apps are not touched.

## Get help

[Open a GitHub issue](https://github.com/FayequeP/howl/issues/new). You need a GitHub
account, and **issues are public**. There is no private support channel yet.

Try to repeat the problem with made-up text in an empty document, then send:

```text
Howl version: 0.1.2
Windows version (press Win+R, run winver):
App and its version:
Model: Off / local (name) / cloud (name)
What I asked, using made-up text:
What I expected:
What happened, and the message Howl showed:
Does it happen every time?
```

**Don't attach** `activity.log`, `notes.json`, `skills.txt`, the `HowlPC` folder, or a
screenshot of real work. Never send passwords, keys or sign-in codes. Quote only the
line that matters, with names replaced. For a security problem, don't post the
details: open an issue that only asks for a private way to report it.
