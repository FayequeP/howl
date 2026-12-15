# Run by the uninstaller when the user chooses to remove their data.
# Deletes the app's data folder and its Windows Credential Manager entries.
param(
    [Parameter(Mandatory)]
    [string] $DataDir,
    [Parameter(Mandatory)]
    [string] $CredentialPrefix
)

$ErrorActionPreference = 'Stop'
Add-Type -Namespace UserData -Name Credentials -MemberDefinition @'
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredEnumerateW(string filter, int flags, out int count, out IntPtr credentials);
[DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern bool CredDeleteW(string target, int type, int flags);
[DllImport("advapi32.dll")]
public static extern void CredFree(IntPtr buffer);
'@

$failed = $false
$count = 0
$list = [IntPtr]::Zero
if ([UserData.Credentials]::CredEnumerateW("$CredentialPrefix*", 0, [ref] $count, [ref] $list)) {
    try {
        for ($i = 0; $i -lt $count; $i++) {
            $entry = [Runtime.InteropServices.Marshal]::ReadIntPtr($list, $i * [IntPtr]::Size)
            # CREDENTIALW starts with DWORD Flags, DWORD Type, LPWSTR TargetName.
            $type = [Runtime.InteropServices.Marshal]::ReadInt32($entry, 4)
            $target = [Runtime.InteropServices.Marshal]::PtrToStringUni(
                [Runtime.InteropServices.Marshal]::ReadIntPtr($entry, 8))
            if (!$target.StartsWith($CredentialPrefix, [StringComparison]::OrdinalIgnoreCase)) {
                continue
            }
            if (![UserData.Credentials]::CredDeleteW($target, $type, 0)) {
                Write-Warning "Could not delete the saved credential $target."
                $failed = $true
            }
        }
    }
    finally {
        [UserData.Credentials]::CredFree($list)
    }
}

if (Test-Path -LiteralPath $DataDir) {
    try {
        Remove-Item -LiteralPath $DataDir -Recurse -Force
    }
    catch {
        Write-Warning "Could not delete $DataDir`: $_"
        $failed = $true
    }
}

if ($failed) {
    exit 1
}
