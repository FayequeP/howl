# Builds the release binaries and the unsigned per-user installer.
# Prints the installer path; in GitHub Actions also sets the step outputs
# installer, file, version, name (shown to people) and id (in file names).
param(
    [switch] $SkipCargoBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$product = & (Join-Path $PSScriptRoot 'product.ps1')
$innoVersion = '6.7.1'

Push-Location $root
try {
    if (!$SkipCargoBuild) {
        $bins = $product.CliExe, $product.TrayExe | ForEach-Object { '--bin', [IO.Path]::GetFileNameWithoutExtension($_) }
        cargo build --release --locked @bins
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
    }

    $metadata = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed with exit code $LASTEXITCODE." }
    if (@($metadata.packages).Count -ne 1) { throw 'Expected exactly one Cargo package.' }
    $version = $metadata.packages[0].version

    $findIscc = Join-Path $PSScriptRoot 'find-iscc.ps1'
    $iscc = & $findIscc
    if (!$iscc) {
        if (!$env:GITHUB_ACTIONS) {
            throw 'Install Inno Setup 6 first (winget install --id JRSoftware.InnoSetup -e); ISCC.exe was not found in Program Files, %LOCALAPPDATA%\Programs or PATH.'
        }
        choco install innosetup --version $innoVersion -y --no-progress
        if ($LASTEXITCODE -ne 0) { throw "Installing Inno Setup failed with exit code $LASTEXITCODE." }
        $iscc = & $findIscc
        if (!$iscc) { throw 'Inno Setup was installed but ISCC.exe was not found.' }
    }
    & $iscc /Qp "/DAppVersion=$version" (Join-Path $PSScriptRoot 'howlpc.iss')
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed with exit code $LASTEXITCODE." }

    $file = "$($product.Id)-$version-windows-x64-setup.exe"
    $installer = Join-Path $root "target\installer\$file"
    if (!(Test-Path -LiteralPath $installer)) { throw "Inno Setup did not produce $installer." }
    if ($env:GITHUB_OUTPUT) {
        "installer=$installer", "file=$file", "version=$version", "name=$($product.Name)", "id=$($product.Id)" |
            Add-Content -LiteralPath $env:GITHUB_OUTPUT
    }
    $installer
}
finally {
    Pop-Location
}
