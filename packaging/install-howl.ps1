# Downloads a Howl release's installer and its .sha256 file from GitHub, checks the
# installer's SHA-256 and runs it only when it matches. On a mismatch it deletes the
# download and stops. It never runs anything else. See docs/installer-and-releases.md.
#
#   irm https://raw.githubusercontent.com/fayequep/zipline/main/packaging/install-howl.ps1 | iex
param(
    # A release version such as 0.2.0; the newest release, pre-releases included, when empty.
    [string] $Version,
    [string] $Repository = 'fayequep/zipline'
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
# Windows PowerShell 5.1 may not offer TLS 1.2, which GitHub requires, by default.
if ($PSVersionTable.PSEdition -ne 'Core') {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
}

if (!$Version) {
    $releases = Invoke-RestMethod -UseBasicParsing -Uri "https://api.github.com/repos/$Repository/releases?per_page=20"
    $newest = @($releases | Where-Object { !$_.draft }) | Select-Object -First 1
    if (!$newest) { throw "$Repository has no published release yet." }
    $Version = $newest.tag_name -replace '^v', ''
}
$file = "HowlPC-$Version-windows-x64-setup.exe"
$base = "https://github.com/$Repository/releases/download/v$Version"
$folder = Join-Path ([IO.Path]::GetTempPath()) "howl-install-$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $folder | Out-Null
try {
    $installer = Join-Path $folder $file
    $checksum = "$installer.sha256"
    Write-Host "Downloading $file and its SHA-256 from $base"
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$file" -OutFile $installer
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$file.sha256" -OutFile $checksum

    # Exactly one line as sha256sum writes it: the hash, spaces, an optional * and the
    # file name, spelled exactly, then at most one line break.
    $line = [IO.File]::ReadAllText($checksum) -replace '\r?\n\z', ''
    if ($line -notmatch '\A([0-9A-Fa-f]{64}) +\*?([^\r\n]+)\z' -or
        ![string]::Equals($Matches[2], $file, [StringComparison]::Ordinal)) {
        throw "$file.sha256 is not a SHA-256 line for $file, so $file was not run."
    }
    $expected = $Matches[1]
    $actual = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash
    if ($actual -ne $expected) {
        throw "The SHA-256 of $file is $actual, but the release says $expected. The download was deleted and not run."
    }
    Write-Host "SHA-256 matches the release: $actual. Starting Setup."
    # Wait for Setup alone: the Howl it starts when it finishes keeps running.
    $setup = Start-Process -FilePath $installer -PassThru
    $setup.WaitForExit()
}
finally {
    Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
}
