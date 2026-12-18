# Windows distribution

Inno Setup 6 builds an unsigned, per-user installer for Howl on x64
Windows. No signing certificate or Store account is needed.

| File | Purpose |
| --- | --- |
| `product.ini` | Product name, publisher and file names; the only place to change them. |
| `howlpc.iss` | The Inno Setup script. |
| `build-installer.ps1` | Builds the release binaries and the installer. |
| `test-installer.ps1` | Installs silently, starts the tray, uninstalls and checks nothing is left. |
| `find-iscc.ps1` | Finds Inno Setup's compiler in Program Files, the per-user folder winget uses, or `PATH`. |
| `install-howl.ps1` | For users: downloads a release's installer, checks its SHA-256 against the `.sha256` file and runs it only on a match. |
| `packaging.Tests.ps1` | Pester tests for the scripts above and for `test-installer.ps1`'s refusal on a PC with Howl or Zipline. |
| `remove-user-data.ps1` | Installed with the app; the uninstaller runs it when the user asks to remove their data. |

See [Installer and releases](../docs/installer-and-releases.md) for what the
installer does, how to cut a release and how to build it locally.
