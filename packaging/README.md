# Windows distribution

The CI workflow uses Inno Setup 6 to build an unsigned, per-user installer
for Zipline on x64 Windows. No signing certificate or Store account is needed.
Setup installs the voice CLI and tray app, with a Start menu entry for Zipline Tray.
Download the `zipline-windows-x64-installer` artifact only from a successful CI
push run on the `main` branch, not from a pull-request run.

To build and smoke-test the installer locally on Windows with Inno Setup 6 and
the Rust toolchain installed, run from the repository root in PowerShell:

```powershell
cargo build --release --locked --bin zipline --bin zipline-tray
$metadata = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
$version = ($metadata.packages | Where-Object name -eq 'zipline').version
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" "/DZiplineVersion=$version" packaging/zipline.iss
./packaging/test-installer.ps1 -Installer "target/installer/Zipline-$version-windows-x64-setup.exe"
```

Use a Windows user profile without Zipline installed for the smoke test.
