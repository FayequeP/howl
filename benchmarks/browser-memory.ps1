param(
    [string]$Log = (Join-Path $HOME 'zipline-browser-workflows.log')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $build = & cargo test --locked --test browser_workflows --no-run --message-format=json
    if ($LASTEXITCODE -ne 0) { throw 'Could not build browser workflow test.' }
    $test = $build | ForEach-Object { $_ | ConvertFrom-Json } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'browser_workflows' } |
        Select-Object -ExpandProperty executable
    $run = Start-Process -FilePath $test -ArgumentList '--ignored', '--nocapture' -NoNewWindow -PassThru `
        -RedirectStandardOutput $Log -RedirectStandardError "$Log.stderr"
    $samples = 0
    $peak = @{ chrome = 0L; msedge = 0L }
    while (-not $run.HasExited) {
        $children = Get-CimInstance Win32_Process -Filter "Name='chrome.exe' OR Name='msedge.exe'"
        $parents = [System.Collections.Generic.HashSet[uint32]]::new()
        [void]$parents.Add($run.Id)
        do {
            $size = $parents.Count
            foreach ($child in $children) {
                if ($parents.Contains($child.ParentProcessId)) { [void]$parents.Add($child.ProcessId) }
            }
        } while ($size -ne $parents.Count)
        $testBytes = (Get-Process -Id $run.Id -ErrorAction SilentlyContinue).WorkingSet64
        foreach ($browser in @('chrome', 'msedge')) {
            $bytes = ($children | Where-Object {
                $_.Name -ieq "$browser.exe" -and $parents.Contains($_.ProcessId)
            } | Measure-Object WorkingSetSize -Sum).Sum
            if ($bytes -gt 0) {
                $peak[$browser] = [Math]::Max([long]$peak[$browser], [long]($bytes + $testBytes))
            }
        }
        $samples++
        Start-Sleep -Milliseconds 100
    }
    Get-Content $Log
    Get-Content "$Log.stderr" | ForEach-Object { [Console]::Error.WriteLine($_) }
    Write-Output "samples=$samples"
    Write-Output "chrome_sampled_peak_combined_working_set_bytes=$($peak.chrome)"
    Write-Output "edge_sampled_peak_combined_working_set_bytes=$($peak.msedge)"
    exit $run.ExitCode
} finally {
    Pop-Location
}
