# Prints the path of Inno Setup 6's compiler, ISCC.exe, or nothing when it is not
# installed. Looks where an all-users install, a per-user install (as winget makes)
# and PATH put it.
$folders = ${env:ProgramFiles(x86)}, $env:ProgramFiles,
    $(if ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA 'Programs' })
foreach ($folder in $folders | Where-Object { $_ }) {
    $iscc = Join-Path $folder 'Inno Setup 6\ISCC.exe'
    if (Test-Path -LiteralPath $iscc -PathType Leaf) { return $iscc }
}
$onPath = Get-Command 'ISCC.exe' -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if ($onPath) { $onPath.Source }
