# Installer and releases

Howl ships as one unsigned Windows installer,
`HowlPC-<version>-windows-x64-setup.exe`, attached to a GitHub release. The
product name, publisher and file names it uses come from
[`packaging/product.ini`](../packaging/product.ini); every script and the
release workflow read them from there.

## Cut a release

1. On a branch, set `version` in `Cargo.toml` (for example `0.2.0`, or
   `0.2.0-beta.1` for a pre-release), run `cargo check` so `Cargo.lock`
   follows, and merge the change into `main` with a green CI run.
2. Tag that commit and push the tag:

   ```sh
   git tag v0.2.0 origin/main
   git push origin v0.2.0
   ```

   Or, without a tag, open **Actions → Release → Run workflow** on `main`;
   the workflow tags the commit `v<Cargo version>` itself.
3. The [Release workflow](../.github/workflows/release.yml) builds the
   installer on Windows, installs it, starts the tray, uninstalls it and checks
   nothing is left (the same test as the `windows-installer` CI job), then
   publishes the release with the installer, its `.sha256` file and notes
   generated from the merged pull requests.

The workflow refuses a tag that does not match the Cargo version, a run from a
branch other than `main`, and a version that is already tagged on another
commit. Running it again on the same tag replaces the release's files. A
version with a hyphen (`0.2.0-beta.1`) is published as a pre-release.

## What the installer does

- Installs for the current Windows account only, without administrator
  rights, into `%LOCALAPPDATA%\Programs\HowlPC`: the tray app
  `howl-tray.exe`, the voice CLI `howl.exe`, the app icon, the
  clean-up script used by the uninstaller, and `LICENSE.txt` and
  `THIRD-PARTY-NOTICES.txt`.
- Adds a **Howl** Start menu entry that starts the tray app, with the wolf
  icon.
- Offers **Start with Windows**, ticked by default. It adds a `HowlPC` value
  under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`; unticking it
  on a later install removes the value.
- Registers **Howl** with its version, publisher and icon in **Settings →
  Apps**.
- Closes a running Howl before it replaces the files, and offers to start
  the tray when it finishes.

Uninstalling (from **Settings → Apps**) closes the tray, removes the program
files, the Start menu entry and the Start with Windows entry, then asks:
**Also remove Howl's downloaded voice models, settings, logs, saved
sign-ins and API keys?** It asks whenever any of the locations below holds
something, and lists those locations. **Yes** deletes
`%LOCALAPPDATA%\HowlPC` (voice runtime and model, provider preference,
first-run marker, `voice.log`, browser profiles) and the `HowlPC/Brain/...`
entries in Windows Credential Manager, and also a `%LOCALAPPDATA%\Zipline`
folder and `Zipline/Brain/...` entries left from Zipline. **No**, the default,
keeps them for a later reinstall. A voice model you placed elsewhere with
`VOSK_DLL` or `VOSK_MODEL` is never touched.

For scripted use, `/VERYSILENT /SUPPRESSMSGBOXES` installs or uninstalls
without questions; a silent uninstall keeps user data unless you add
`/PURGEDATA`.

## Upgrading from Zipline

Howl was called Zipline before. Its installer keeps Zipline's AppGuid, so
Windows treats it as an upgrade of an installed Zipline, not a second app:

- Setup closes a running `zipline-tray.exe` or `zipline.exe`, removes the old
  `%LOCALAPPDATA%\Programs\Zipline` folder, its **Zipline** Start menu entry
  and its `Zipline` Start with Windows value, and installs into
  `%LOCALAPPDATA%\Programs\HowlPC`. A program folder the user chose instead
  is reused, without `zipline.exe` and `zipline-tray.exe`. Whether Start with
  Windows was ticked carries over, and so does turning Zipline off in Windows
  **Startup apps**.
- Each time `howl-tray.exe` or `howl.exe` starts while `%LOCALAPPDATA%\Zipline`
  exists, it moves that folder's contents into `%LOCALAPPDATA%\HowlPC`: the
  voice model, settings, saved tasks, logs and first-run marker. A file that
  already exists in `%LOCALAPPDATA%\HowlPC` is kept and the Zipline copy stays
  where it was. It also moves saved sign-ins and API keys from
  `Zipline/Brain/...` to `HowlPC/Brain/...` in Windows Credential Manager. If
  something cannot be moved, the tray says so and tries again on its next
  start. Saved task files written by Zipline still load.
- `howl.exe` renames `zipline-skills.txt` and `zipline-audit.log` in its working
  folder to `howlpc-skills.txt` and `howlpc-audit.log` when it uses those
  default names and the new files do not exist yet.
- Uninstalling with data removal also deletes a `%LOCALAPPDATA%\Zipline`
  folder and `Zipline/Brain/...` entries the app has not moved yet, and its
  question lists every folder and set of saved entries it deletes.

## The beta is unsigned

The installer has no code-signing certificate, so Windows SmartScreen warns
before it runs. A user sees:

1. The browser may say the file "isn't commonly downloaded". In Edge, open the
   download's **…** menu, choose **Keep**, then **Show more → Keep anyway**.
2. Running the file shows **Windows protected your PC** with only a **Don't
   run** button. Choose **More info**: the publisher shows as **Unknown
   publisher**.
3. Choose **Run anyway**. Setup starts without an administrator prompt.

On a PC managed by an organisation, SmartScreen may offer no **Run anyway**;
the user then needs their administrator. Before clicking through, check that
the file came from this repository's release page and, if in doubt, that its
SHA-256 (`Get-FileHash .\HowlPC-<version>-windows-x64-setup.exe` in
PowerShell) matches the `.sha256` file on the release.

## Build and test locally

On Windows with Rust and Inno Setup 6, from the repository root:

```powershell
$installer = ./packaging/build-installer.ps1
./packaging/test-installer.ps1 -Installer $installer
```

The test needs a Windows account where neither Howl nor Zipline is
installed, running or holding a data folder: it fakes a Zipline install,
upgrades it, starts the tray, uninstalls three times, then upgrades a fake
Zipline install in a temporary folder and uninstalls it.
