# Pester 5 tests for check-release.ps1: Invoke-Pester -Path tools/windows-release-check
# They install nothing: every artifact is stand-in bytes, and the signature Windows would
# report is mocked. The install steps themselves run only on a disposable Windows machine.
BeforeAll {
    $check = Join-Path $PSScriptRoot 'check-release.ps1'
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
            @{ case = 'an unsigned file'; status = 'NotSigned'; publisher = 'Howl Test'; signed = $false; stamped = $false },
            @{ case = 'a signature Windows does not trust'; status = 'NotTrusted'; publisher = 'Howl Test'; signed = $true; stamped = $true },
            @{ case = 'another publisher'; status = 'Valid'; publisher = 'Howl'; signed = $true; stamped = $true },
            @{ case = 'a signature with no timestamp'; status = 'Valid'; publisher = 'Howl Test'; signed = $true; stamped = $false }
        ) {
            Set-Signature $status $(if ($signed) { $howl }) $(if ($stamped) { $stamp })
            { & $check -Installer (New-Artifact '9.8.7') -Kind SignedCandidate -Publisher $publisher -LogDir $logs } |
                Should -Throw '*signature*'
        }

        It 'needs the publisher to expect' {
            { & $check -Installer (New-Artifact '9.8.7') -Kind SignedCandidate -LogDir $logs } | Should -Throw '*-Publisher*'
        }
    }

    Context 'previous release' {
        It 'refuses a previous release that is <case>' -TestCases @(
            @{ case = 'newer'; version = '9.10.0' }, @{ case = 'the same version'; version = '9.8.7' }
        ) {
            $older = New-Item -ItemType Directory -Path (Join-Path $files 'previous')
            $previous = New-Artifact $version -folder $older.FullName
            { & $check -Installer (New-Artifact '9.8.7') -Previous $previous -Kind UnsignedBeta -LogDir $logs } |
                Should -Throw '*not older*'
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
