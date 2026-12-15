# For throwaway CI machines only: lets desktop apps use the microphone on this machine and
# account. On your own PC, change this in Windows microphone privacy settings instead.
$store = 'SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone'
foreach ($key in "HKLM:\$store", "HKCU:\$store", "HKCU:\$store\NonPackaged") {
    $previous = (Get-ItemProperty -LiteralPath $key -Name Value -ErrorAction SilentlyContinue).Value
    Write-Host "$key was '$previous'"
    if ($previous -eq 'Allow') { continue }
    try {
        if (!(Test-Path -LiteralPath $key)) { New-Item -Path $key -Force -ErrorAction Stop | Out-Null }
        Set-ItemProperty -LiteralPath $key -Name Value -Value Allow -ErrorAction Stop
    } catch {
        Write-Warning "Could not allow microphone access in ${key}: $_"
    }
}
$policy = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\AppPrivacy' -ErrorAction SilentlyContinue
Write-Host "LetAppsAccessMicrophone policy: '$($policy.LetAppsAccessMicrophone)'"
