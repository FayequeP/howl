# Pester 5 tests for check-release.ps1: Invoke-Pester -Path tools/windows-release-check
# They install nothing: every artifact is stand-in bytes, and the signature Windows would
# report is mocked. The install steps run against a simulated Setup in a temporary folder;
# the real ones run only on a disposable Windows machine.
BeforeAll {
    $check = Join-Path $PSScriptRoot 'check-release.ps1'
    # Without this, a refusal test could pass on the text of a parse error.
    $parseErrors = $null
    [Management.Automation.Language.Parser]::ParseFile($check, [ref] $null, [ref] $parseErrors) | Out-Null
    if ($parseErrors) { throw "check-release.ps1 does not parse here: $($parseErrors[0].Message)" }
    if (!(Get-Command Get-AuthenticodeSignature -ErrorAction SilentlyContinue)) {
        function global:Get-AuthenticodeSignature([string] $LiteralPath) { throw "Windows only: $LiteralPath" }
    }

    function New-Artifact([string] $version, [string] $text = "setup $version", [string] $folder = $files) {
        $path = Join-Path $folder "HowlPC-$version-windows-x64-setup.exe"
        [IO.File]::WriteAllText($path, $text)
        $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
        [IO.File]::WriteAllText("$path.sha256", "$hash  $(Split-Path -Leaf $path)`n")
        $path
    }

    function New-Certificate([string] $name) {
        $key = [Security.Cryptography.RSA]::Create(2048)
        $request = [Security.Cryptography.X509Certificates.CertificateRequest]::new(
            "CN=$name, O=Test", $key, [Security.Cryptography.HashAlgorithmName]::SHA256,
            [Security.Cryptography.RSASignaturePadding]::Pkcs1)
        $request.CreateSelfSigned([DateTimeOffset]::Now.AddDays(-1), [DateTimeOffset]::Now.AddDays(1))
    }

    function Set-Signature([string] $status, $signer, $timestamp) {
        $signature.Status = $status
        $signature.SignerCertificate = $signer
        $signature.TimeStamperCertificate = $timestamp
    }

    function Read-Report { Get-Content -Raw -LiteralPath (Join-Path $logs 'report.json') | ConvertFrom-Json }

    $howl = New-Certificate 'Howl Test'
    $stamp = New-Certificate 'Timestamp Test'
}

Describe 'check-release.ps1' {
    BeforeEach {
        $files = Join-Path $TestDrive ([guid]::NewGuid().ToString('N'))
        $logs = Join-Path $files 'logs'
        New-Item -ItemType Directory -Path $files | Out-Null
        $signature = [pscustomobject]@{ Status = ''; SignerCertificate = $null; TimeStamperCertificate = $null }
        Set-Signature 'NotSigned'
        Mock Get-AuthenticodeSignature { $signature }
        Mock Start-Process { throw "Started $FilePath" }
        $savedRunner = $env:GITHUB_ACTIONS, $env:RUNNER_ENVIRONMENT
        $env:GITHUB_ACTIONS = $env:RUNNER_ENVIRONMENT = $null
    }

    AfterEach {
        $env:GITHUB_ACTIONS, $env:RUNNER_ENVIRONMENT = $savedRunner
        Should -Invoke Start-Process -Times 0 -Exactly -Because 'nothing may run an artifact here'
    }

    Context 'artifact checks' {
        It 'passes an unsigned beta, and says it is not a signed candidate and was not installed' {
            & $check -Installer (New-Artifact '9.8.7') -Kind UnsignedBeta -LogDir $logs
            $report = Read-Report
            $report.artifacts[0].version | Should -Be '9.8.7'
            $report.artifacts[0].signature | Should -Be 'NotSigned'
            $null -eq $report.artifacts[0].publisher | Should -BeTrue
            $report.steps.artifacts | Should -Be 'passed'
            foreach ($step in 'packageTest', 'cleanInstall', 'upgrade', 'rollback', 'uninstall') {
                $report.steps.$step | Should -Be 'not run'
            }
            $report.signedCandidateRehearsed | Should -BeFalse
        }

        It 'refuses changed bytes and records the failure' {
            $installer = New-Artifact '9.8.7'
            [IO.File]::AppendAllText($installer, 'x')
            { & $check -Installer $installer -Kind UnsignedBeta -LogDir $logs } | Should -Throw '*SHA-256*'
            (Read-Report).steps.artifacts | Should -Be 'failed'
        }

        It 'refuses a checksum file that is <case>' -TestCases @(
            @{ case = 'missing'; text = $null },
            @{ case = 'empty'; text = '' },
            @{ case = 'for another file'; text = { "$hash  HowlPC-9.8.6-windows-x64-setup.exe`n" } },
            @{ case = 'more than one line'; text = { "$hash  $name`n$hash  $name`n" } }
        ) {
            $installer = New-Artifact '9.8.7'
            $name = Split-Path -Leaf $installer
            $hash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash
            if ($null -eq $text) { Remove-Item -LiteralPath "$installer.sha256" }
            else { [IO.File]::WriteAllText("$installer.sha256", $(if ($text -is [scriptblock]) { & $text } else { $text })) }
            { & $check -Installer $installer -Kind UnsignedBeta -LogDir $logs } | Should -Throw '*sha256*'
        }

        It 'refuses a file that is not named as a Howl installer' {
            $installer = New-Artifact '9.8.7'
            $other = Join-Path $files 'setup.exe'
            Move-Item -LiteralPath $installer -Destination $other
            { & $check -Installer $other -Kind UnsignedBeta -LogDir $logs } | Should -Throw '*not named*'
        }

        It 'refuses an unsigned beta whose signature is <status>' -TestCases @(
            @{ status = 'Valid' }, @{ status = 'HashMismatch' }, @{ status = 'NotTrusted' }, @{ status = 'UnknownError' }
        ) {
            Set-Signature $status $howl $stamp
            { & $check -Installer (New-Artifact '9.8.7') -Kind UnsignedBeta -LogDir $logs } | Should -Throw "*$status*"
        }
    }

    Context 'signed candidate' {
        It 'accepts a valid, timestamped signature by the named publisher, but claims no rehearsal' {
            Set-Signature 'Valid' $howl $stamp
            & $check -Installer (New-Artifact '9.8.7') -Kind SignedCandidate -Publisher 'Howl Test' -LogDir $logs
            $report = Read-Report
            $report.artifacts[0].publisher | Should -Be 'Howl Test'
            $report.steps.artifacts | Should -Be 'passed'
            $report.signedCandidateRehearsed | Should -BeFalse
        }

        It 'refuses <case>' -TestCases @(
            @{ case = 'an unsigned file'; status = 'NotSigned'; publisher = 'Howl Test'; signed = $false; stamped = $false; why = 'NotSigned*must be Valid' },
            @{ case = 'a signature Windows does not trust'; status = 'NotTrusted'; publisher = 'Howl Test'; signed = $true; stamped = $true; why = 'NotTrusted*must be Valid' },
            @{ case = 'another publisher'; status = 'Valid'; publisher = 'Howl'; signed = $true; stamped = $true; why = "must be by 'Howl'" },
            @{ case = 'a publisher that differs only by an invisible character'; status = 'Valid'; publisher = "Howl$([char] 0x200B) Test"; signed = $true; stamped = $true; why = 'must be by' },
            @{ case = 'a signature with no timestamp'; status = 'Valid'; publisher = 'Howl Test'; signed = $true; stamped = $false; why = 'has no timestamp' }
        ) {
            Set-Signature $status $(if ($signed) { $howl }) $(if ($stamped) { $stamp })
            { & $check -Installer (New-Artifact '9.8.7') -Kind SignedCandidate -Publisher $publisher -LogDir $logs } |
                Should -Throw "HowlPC-9.8.7-windows-x64-setup.exe has signature status*$why*"
            (Read-Report).steps.artifacts | Should -Be 'failed'
        }

        It 'needs the publisher to expect' {
            { & $check -Installer (New-Artifact '9.8.7') -Kind SignedCandidate -LogDir $logs } | Should -Throw '*-Publisher*'
        }
    }

    Context 'previous release' {
        It 'refuses <version> as the release before <candidate>' -TestCases @(
            @{ version = '9.10.0'; candidate = '9.8.7' },
            @{ version = '9.8.7'; candidate = '9.8.7' },
            @{ version = '9.8.7'; candidate = '9.8.7-beta.1' },
            @{ version = '9.8.7-beta.2'; candidate = '9.8.7-beta.1' },
            @{ version = '9.8.7-beta.1'; candidate = '9.8.7-beta.1' },
            @{ version = '9.8.8-beta.1'; candidate = '9.8.7' }
        ) {
            $older = New-Item -ItemType Directory -Path (Join-Path $files 'previous')
            $previous = New-Artifact $version -folder $older.FullName
            { & $check -Installer (New-Artifact $candidate) -Previous $previous -Kind UnsignedBeta -LogDir $logs } |
                Should -Throw '*not older*'
            (Read-Report).steps.artifacts | Should -Be 'failed'
        }

        It 'accepts <version> as the release before <candidate>' -TestCases @(
            @{ version = '9.8.6'; candidate = '9.8.7' },
            @{ version = '9.8.6'; candidate = '9.8.7-beta.1' },
            @{ version = '9.8.7-beta.1'; candidate = '9.8.7' }
        ) {
            & $check -Installer (New-Artifact $candidate) -Previous (New-Artifact $version) -Kind UnsignedBeta -LogDir $logs
            (Read-Report).steps.artifacts | Should -Be 'passed'
        }

        It 'refuses changed bytes in the previous release too' {
            $previous = New-Artifact '9.8.6'
            [IO.File]::AppendAllText($previous, 'x')
            { & $check -Installer (New-Artifact '9.8.7') -Previous $previous -Kind UnsignedBeta -LogDir $logs } |
                Should -Throw '*SHA-256*'
        }
    }

    Context 'installing' {
        It 'refuses a machine it cannot tell is disposable, and leaves no trace: <case>' -TestCases @(
            @{ case = 'no CI'; actions = $null; runner = $null },
            @{ case = 'a self-hosted runner'; actions = 'true'; runner = 'self-hosted' },
            @{ case = 'a runner name outside Actions'; actions = $null; runner = 'github-hosted' }
        ) {
            $env:GITHUB_ACTIONS = $actions
            $env:RUNNER_ENVIRONMENT = $runner
            $installer = New-Artifact '9.8.7'
            $previous = New-Artifact '9.8.6'
            { & $check -Installer $installer -Previous $previous -Kind UnsignedBeta -InstallOnDisposableMachine -LogDir $logs } |
                Should -Throw 'Refusing to install:*'
            Test-Path -LiteralPath $logs | Should -BeFalse
        }

        It 'on a hosted runner, still stops before installing over existing Howl data' -Skip:($env:OS -ne 'Windows_NT') {
            $env:GITHUB_ACTIONS = 'true'
            $env:RUNNER_ENVIRONMENT = 'github-hosted'
            $savedLocal = $env:LOCALAPPDATA
            $env:LOCALAPPDATA = Join-Path $files 'local'
            try {
                $notes = Join-Path $env:LOCALAPPDATA 'HowlPC\notes.json'
                New-Item -ItemType File -Force -Path $notes -Value 'mine' | Out-Null
                { & $check -Installer (New-Artifact '9.8.7') -Previous (New-Artifact '9.8.6') -Kind UnsignedBeta -InstallOnDisposableMachine -LogDir $logs } |
                    Should -Throw 'Refusing to run:*Found:*HowlPC*'
                Get-Content -LiteralPath $notes | Should -Be 'mine'
                (Read-Report).steps.packageTest | Should -Be 'failed'
            }
            finally { $env:LOCALAPPDATA = $savedLocal }
        }
    }
}

# The unchanged script in a copy of its folders, with a simulated Setup that installs two
# files. $fault runs while the Setup that writes $faultLog is at work.
Describe 'check-release.ps1 with a simulated Setup' {
    BeforeEach {
        $files = Join-Path $TestDrive ([guid]::NewGuid().ToString('N'))
        $logs = Join-Path $files 'logs'
        $copy = Join-Path $files 'tools/windows-release-check/check-release.ps1'
        New-Item -ItemType Directory -Path (Split-Path -Parent $copy), (Join-Path $files 'packaging') | Out-Null
        Copy-Item -LiteralPath $check -Destination $copy
        $realPackaging = Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) 'packaging'
        Copy-Item -LiteralPath (Join-Path $realPackaging 'product.ps1') -Destination (Join-Path $files 'packaging')
        # A script stands in for the CLI, so the check can run it on any system.
        (Get-Content -LiteralPath (Join-Path $realPackaging 'product.ini')) -replace '^CliExe=howl\.exe$', 'CliExe=howl.ps1' |
            Set-Content -LiteralPath (Join-Path $files 'packaging/product.ini')
        Set-Content -LiteralPath (Join-Path $files 'packaging/test-installer.ps1') -Value @'
if (!('SimulatedProbe' -as [type])) {
    Add-Type 'public static class SimulatedProbe {
        public static System.IntPtr Window(string name, int id) { return new System.IntPtr(1); }
        public static string[] Windows(int id) { return new string[0]; } }'
}
[psobject].Assembly.GetType('System.Management.Automation.TypeAccelerators')::Add('InstallerProbe', [SimulatedProbe])
'@
        $savedEnvironment = $env:OS, $env:LOCALAPPDATA, $env:GITHUB_ACTIONS, $env:RUNNER_ENVIRONMENT
        $env:OS = 'Windows_NT'
        $env:GITHUB_ACTIONS = 'true'
        $env:RUNNER_ENVIRONMENT = 'github-hosted'
        $env:LOCALAPPDATA = Join-Path $files 'local'
        $data = Join-Path $env:LOCALAPPDATA 'HowlPC'
        $programs = Join-Path $env:LOCALAPPDATA 'Programs/HowlPC'

        # Keep the registry and the Start menu of the account running the tests out of it.
        function Test-Path([string] $LiteralPath, [string] $PathType = 'Any') {
            if ($LiteralPath -like 'HKCU:*') { return $false }
            Microsoft.PowerShell.Management\Test-Path -LiteralPath $LiteralPath -PathType $PathType
        }
        function Join-Path([string] $Path, [string] $ChildPath) {
            if ($ChildPath -like '*.lnk') { $Path = $files }
            Microsoft.PowerShell.Management\Join-Path -Path $Path -ChildPath $ChildPath
        }
        $setup = @{ version = ''; planted = $false }
        $fault = $null
        $faultLog = ''
        Mock Get-ItemProperty { [pscustomobject]@{ DisplayVersion = $setup.version; UninstallString = 'uninstall' } }
        Mock Get-Process { }
        Mock Start-Sleep { }
        Mock Get-AuthenticodeSignature { [pscustomobject]@{ Status = 'Valid'; SignerCertificate = $howl; TimeStamperCertificate = $stamp } }
        Mock Start-Process {
            if ($FilePath -eq 'uninstall') {
                Remove-Item -LiteralPath $programs -Recurse -Force
                if ($ArgumentList -contains '/PURGEDATA' -and (Test-Path $data)) { Remove-Item -LiteralPath $data -Recurse -Force }
            }
            elseif ($FilePath -match 'HowlPC-(.+)-windows-x64-setup\.exe$') {
                $setup.version = $Matches[1]
                New-Item -ItemType Directory -Force -Path $programs | Out-Null
                Set-Content -LiteralPath (Join-Path $programs 'howl.ps1') -Value 'exit 0'
                Set-Content -LiteralPath (Join-Path $programs 'howl-tray.exe') -Value $setup.version
                Set-Content -LiteralPath (Join-Path $programs 'unins000.dat') -Value ([guid]::NewGuid())
                if ($fault -and "$ArgumentList" -like "*$faultLog*") {
                    & $fault
                    $setup.planted = $true
                }
            }
            [pscustomobject]@{ ExitCode = 0; HasExited = $false; Id = 1 }
        }
        function Invoke-Check {
            & $copy -Installer (New-Artifact '9.8.7') -Previous (New-Artifact '9.8.6') -Kind SignedCandidate -Publisher 'Howl Test' `
                -InstallOnDisposableMachine -LogDir $logs
        }
    }

    AfterEach {
        $env:OS, $env:LOCALAPPDATA, $env:GITHUB_ACTIONS, $env:RUNNER_ENVIRONMENT = $savedEnvironment
        # An alias, because the Windows-only test above may have loaded the real type already.
        [psobject].Assembly.GetType('System.Management.Automation.TypeAccelerators')::Remove('InstallerProbe') | Out-Null
    }

    It 'passes every step when nothing is lost or left behind' {
        Invoke-Check
        $report = Read-Report
        foreach ($step in $report.steps.PSObject.Properties) { $step.Value | Should -Be 'passed' -Because $step.Name }
        $report.signedCandidateRehearsed | Should -BeTrue
    }

    It 'fails the <step> when Setup <case>' -TestCases @(
        @{ step = 'upgrade'; case = "deletes the user's model settings"; damaged = 'models.json'; change = { Remove-Item -LiteralPath $path } },
        @{ step = 'rollback'; case = "deletes the user's model settings"; damaged = 'models.json'; change = { Remove-Item -LiteralPath $path } },
        @{ step = 'upgrade'; case = 'rewrites the notes as UTF-16'; damaged = 'notes.json'; change = { [IO.File]::WriteAllText($path, [IO.File]::ReadAllText($path), [Text.Encoding]::Unicode) } },
        @{ step = 'rollback'; case = 'adds a byte order mark to the saved tasks'; damaged = 'skills.txt'; change = { [IO.File]::WriteAllText($path, [IO.File]::ReadAllText($path), [Text.Encoding]::UTF8) } }
    ) {
        $faultLog = "check-$step.log"
        $fault = {
            $path = Join-Path $data $damaged
            Test-Path $path | Should -BeTrue -Because 'the fault needs a file to change'
            & $change
        }
        { Invoke-Check } | Should -Throw "$damaged changed after the $step."
        $setup.planted | Should -BeTrue
        $report = Read-Report
        $report.steps.$step | Should -Be 'failed'
        $report.signedCandidateRehearsed | Should -BeFalse
    }

    It 'fails the rollback when it leaves <name>' -TestCases @(
        @{ name = 'old.dll' }, @{ name = 'uninstall-helper.dll' }, @{ name = 'unins000.dll' }, @{ name = 'plugins/unins000.exe' }
    ) {
        $faultLog = 'check-rollback.log'
        $fault = { New-Item -ItemType File -Force -Path (Join-Path $programs $name) -Value 'left behind' | Out-Null }
        { Invoke-Check } | Should -Throw "Program files after the rollback differ*$(Split-Path -Leaf $name)*"
        $setup.planted | Should -BeTrue
        (Read-Report).steps.rollback | Should -Be 'failed'
    }
}
