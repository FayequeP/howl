# Windows release check

`check-release.ps1` checks a Howl installer before anyone calls it a release
candidate. It works on files you already have: it downloads, signs, uploads and
publishes nothing. Nothing runs it automatically.

## Check the files

Put the installer and its `.sha256` file in one folder, then on Windows:

```powershell
./tools/windows-release-check/check-release.ps1 -Kind UnsignedBeta -Installer C:\check\HowlPC-0.1.2-windows-x64-setup.exe
```

This runs no installer. It stops unless the name is a Howl installer's, the
SHA-256 matches, and the signature is what `-Kind` says:

| `-Kind` | Signature it accepts |
| --- | --- |
| `UnsignedBeta` | None. Any signature, valid or broken, is refused. |
| `SignedCandidate` | Valid on this PC, timestamped, and by exactly the `-Publisher` you name. |

The `.sha256` file shows the installer was not changed or cut short after that
file was written. It does not show who built it. A valid signature does not
mean SmartScreen will stay quiet; look at that on a real download.

## Rehearse install, upgrade, rollback and uninstall

Add `-InstallOnDisposableMachine` and `-Previous`, an older installer with its
`.sha256` file. **These steps overwrite and delete Howl, its data and its saved
sign-ins.** The script refuses to start them anywhere except Windows Sandbox or
a GitHub-hosted runner, and there is no switch to override that. It also
refuses an account that already holds Howl or Zipline.

`-Previous` must be an older version. A pre-release may come before its own
final release, but two pre-releases of one version are refused, because the
script does not order them.

In order, it:

1. runs [`packaging/test-installer.ps1`](../../packaging/test-installer.ps1);
2. installs the candidate on the clean account and removes it;
3. installs the previous release, adds a synthetic model choice, note and saved
   task, starts the tray, and upgrades over it;
4. rolls back by running the previous installer over the candidate;
5. uninstalls keeping the data, reinstalls the candidate, then uninstalls with
   `/PURGEDATA`.

After the upgrade and the rollback, the program files must equal a clean
install of that version, apart from Setup's own `unins000` files. The settings
must be the same byte for byte, and the tray must start without an error
dialog.

To use Windows Sandbox, save this as `howl-check.wsb` with your own folders and
open it. The sandbox has no network and sees both folders read-only.

```xml
<Configuration>
  <Networking>Disable</Networking>
  <MappedFolders>
    <MappedFolder><HostFolder>C:\src\howl</HostFolder><SandboxFolder>C:\howl</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>C:\check</HostFolder><SandboxFolder>C:\check</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
  </MappedFolders>
</Configuration>
```

Then, in PowerShell inside the sandbox:

```powershell
powershell -ExecutionPolicy Bypass -File C:\howl\tools\windows-release-check\check-release.ps1 -Kind UnsignedBeta `
  -Installer C:\check\HowlPC-0.1.2-windows-x64-setup.exe -Previous C:\check\HowlPC-0.1.1-windows-x64-setup.exe `
  -InstallOnDisposableMachine
```

Copy the report out before you close the sandbox; closing it deletes everything.

## Read the result

`report.json` in `-LogDir` (by default `howl-release-check` in the temp folder)
lists each step as `passed`, `failed` or `not run`, beside the hashes and
signatures it saw. `signedCandidateRehearsed` is true only when a
`SignedCandidate` passed every step. An unsigned beta that passes everything is
still an unsigned beta: repeat the whole run on the exact signed file.

It does not check SmartScreen, what the app does after it starts, settings that
a newer version rewrote in a new format, or a rollback after a failed upgrade.

## Test the script

With Pester 5, on Windows or Linux. These tests install nothing: they use a
mocked signature and a simulated Setup. One of them runs only on Windows.

```powershell
Invoke-Pester -Path tools/windows-release-check
```
