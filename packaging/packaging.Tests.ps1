# Pester 5 tests for the packaging scripts: Invoke-Pester -Path packaging
BeforeAll {
    $installScript = Join-Path $PSScriptRoot 'install-howl.ps1'
    $findIscc = Join-Path $PSScriptRoot 'find-iscc.ps1'
    $testInstaller = Join-Path $PSScriptRoot 'test-installer.ps1'
    $product = & (Join-Path $PSScriptRoot 'product.ps1')
}

Describe 'install-howl.ps1' {
    BeforeAll {
        $releaseVersion = '9.8.7-beta.1'
        $file = "$($product.Id)-$releaseVersion-windows-x64-setup.exe"
        $served = Join-Path $TestDrive 'served'
        New-Item -ItemType Directory -Path $served | Out-Null
        $installerBytes = [byte[]](0x4D, 0x5A) + [Text.Encoding]::ASCII.GetBytes('stand-in for the setup program')
        $goodHash = [BitConverter]::ToString(
            [Security.Cryptography.SHA256]::Create().ComputeHash($installerBytes)).Replace('-', '').ToLowerInvariant()

        # Serve the release, as sha256sum and the release workflow write the checksum.
        function Publish([string] $checksumLine, [byte[]] $bytes = $installerBytes) {
            [IO.File]::WriteAllBytes((Join-Path $served $file), $bytes)
            [IO.File]::WriteAllText((Join-Path $served "$file.sha256"), "$checksumLine`n")
        }
    }

    BeforeEach {
        $temp = Join-Path $TestDrive "temp-$([guid]::NewGuid().ToString('N'))"
        New-Item -ItemType Directory -Path $temp | Out-Null
        $saved = $env:TEMP, $env:TMP, $env:TMPDIR
        $env:TEMP = $env:TMP = $env:TMPDIR = $temp
        $requested = [Collections.Generic.List[string]]::new()
        $ran = [Collections.Generic.List[string]]::new()
        Mock Invoke-WebRequest {
            $requested.Add($Uri)
            Copy-Item -LiteralPath (Join-Path $served ([Uri] $Uri).Segments[-1]) -Destination $OutFile
        }
        Mock Invoke-RestMethod {
            $requested.Add($Uri)
            @(
                [pscustomobject]@{ tag_name = 'v10.0.0'; draft = $true },
                [pscustomobject]@{ tag_name = "v$releaseVersion"; draft = $false },
                [pscustomobject]@{ tag_name = 'v1.0.0'; draft = $false }
            )
        }
        $waited = [Collections.Generic.List[string]]::new()
        # Setup as Windows starts it: the call returns at once, and the script waits on the
        # process it gets back. Setup's own last step may start Howl, which keeps running.
        Mock Start-Process {
            $ran.Add($FilePath)
            $Wait | Should -BeFalse -Because 'waiting on the whole process tree would outlive Setup'
            $PassThru | Should -BeTrue
            Test-Path -LiteralPath $FilePath | Should -BeTrue
            (Get-FileHash -LiteralPath $FilePath -Algorithm SHA256).Hash | Should -Be $goodHash
            $exits = $waited
            $setup = [pscustomobject]@{ Path = $FilePath }
            $setup | Add-Member -MemberType ScriptMethod -Name WaitForExit -Value { $exits.Add($this.Path) }.GetNewClosure()
            $setup
        }
    }

    AfterEach {
        $env:TEMP, $env:TMP, $env:TMPDIR = $saved
        @(Get-ChildItem -LiteralPath $temp -Force) | Should -BeNullOrEmpty -Because 'the download never stays behind'
    }

    It 'runs the installer when its SHA-256 matches the release file' {
        Publish "$goodHash  $file"
        & $installScript -Version $releaseVersion
        $ran.Count | Should -Be 1
        Split-Path -Leaf $ran[0] | Should -Be $file
        $waited | Should -Be @($ran[0]) -Because 'it waits for Setup itself, then deletes the download'
        $requested | Should -Be @(
            "https://github.com/fayequep/zipline/releases/download/v$releaseVersion/$file",
            "https://github.com/fayequep/zipline/releases/download/v$releaseVersion/$file.sha256")
    }

    It 'accepts the hash in capitals and the binary-mode marker' {
        Publish "$($goodHash.ToUpperInvariant()) *$file"
        & $installScript -Version $releaseVersion
        $ran.Count | Should -Be 1
    }

    It 'installs the newest published release, pre-releases included, when no version is given' {
        Publish "$goodHash  $file"
        & $installScript
        $requested[0] | Should -Be 'https://api.github.com/repos/fayequep/zipline/releases?per_page=20'
        Split-Path -Leaf $ran[0] | Should -Be $file
    }

    It 'refuses to run an installer whose SHA-256 does not match' {
        Publish "$goodHash  $file" ([Text.Encoding]::ASCII.GetBytes('tampered download'))
        { & $installScript -Version $releaseVersion } | Should -Throw '*SHA-256 of*deleted and not run*'
        $ran.Count | Should -Be 0
    }

    It 'refuses when the checksum file names another file' {
        Publish "$goodHash  HowlPC-1.0.0-windows-x64-setup.exe"
        { & $installScript -Version $releaseVersion } | Should -Throw "*not a SHA-256 line for $file*"
        $ran.Count | Should -Be 0
    }

    It 'refuses when the checksum file holds no SHA-256' {
        foreach ($line in '', 'not found', "$($goodHash.Substring(1))  $file") {
            Publish $line
            { & $installScript -Version $releaseVersion } | Should -Throw '*not a SHA-256 line*'
        }
        $ran.Count | Should -Be 0
    }

    It 'accepts one line ended by <ending>' -TestCases @(
        @{ ending = 'nothing'; text = '' },
        @{ ending = 'LF'; text = "`n" },
        @{ ending = 'CRLF'; text = "`r`n" }
    ) {
        [IO.File]::WriteAllBytes((Join-Path $served $file), $installerBytes)
        [IO.File]::WriteAllText((Join-Path $served "$file.sha256"), "$goodHash  $file$text")
        & $installScript -Version $releaseVersion
        $ran.Count | Should -Be 1
    }

    It 'refuses a checksum file that is not exactly one line: <case>' -TestCases @(
        @{ case = 'digest and name on two lines (LF)'; text = { "$goodHash`n$file`n" } },
        @{ case = 'digest and name on two lines (CRLF)'; text = { "$goodHash`r`n$file`r`n" } },
        @{ case = 'a tab between digest and name'; text = { "$goodHash`t$file`n" } },
        @{ case = 'a second line'; text = { "$goodHash  $file`nanother line`n" } },
        @{ case = 'two line breaks at the end'; text = { "$goodHash  $file`n`n" } }
    ) {
        [IO.File]::WriteAllBytes((Join-Path $served $file), $installerBytes)
        [IO.File]::WriteAllText((Join-Path $served "$file.sha256"), (& $text))
        { & $installScript -Version $releaseVersion } | Should -Throw '*not a SHA-256 line*'
        $ran.Count | Should -Be 0
    }

    It 'refuses a file name that is not spelled exactly: <case>' -TestCases @(
        @{ case = 'lower case'; name = { $file.ToLowerInvariant() } },
        @{ case = 'a soft hyphen before .exe'; name = { $file.Replace('.exe', "$([char]0xAD).exe") } },
        @{ case = 'a folder before the name'; name = { "dist/$file" } }
    ) {
        Publish "$goodHash  $(& $name)"
        { & $installScript -Version $releaseVersion } | Should -Throw '*not a SHA-256 line*'
        $ran.Count | Should -Be 0
    }

    It "names the installer as product.ini's Id does" {
        Get-Content -Raw -LiteralPath $installScript | Should -Match ([regex]::Escape("$($product.Id)-`$Version-windows-x64-setup.exe"))
    }
}

Describe 'find-iscc.ps1' {
    BeforeEach {
        $saved = ${env:ProgramFiles(x86)}, $env:ProgramFiles, $env:LOCALAPPDATA, $env:PATH
        $empty = Join-Path $TestDrive 'empty'
        New-Item -ItemType Directory -Force -Path $empty | Out-Null
        ${env:ProgramFiles(x86)} = $env:ProgramFiles = $env:LOCALAPPDATA = $empty
        $env:PATH = $empty
    }

    AfterEach {
        ${env:ProgramFiles(x86)}, $env:ProgramFiles, $env:LOCALAPPDATA, $env:PATH = $saved
    }

    It 'finds the per-user Inno Setup that winget installs' {
        $user = Join-Path $TestDrive 'user'
        $iscc = Join-Path $user 'Programs\Inno Setup 6\ISCC.exe'
        New-Item -ItemType File -Force -Path $iscc | Out-Null
        $env:LOCALAPPDATA = $user
        & $findIscc | Should -Be $iscc
    }

    It 'prefers the all-users install' {
        $machine = Join-Path $TestDrive 'machine'
        $iscc = Join-Path $machine 'Inno Setup 6\ISCC.exe'
        New-Item -ItemType File -Force -Path $iscc | Out-Null
        ${env:ProgramFiles(x86)} = $machine
        $env:LOCALAPPDATA = Join-Path $TestDrive 'user'
        & $findIscc | Should -Be $iscc
    }

    It 'prints nothing when Inno Setup is not installed' {
        & $findIscc | Should -BeNullOrEmpty
    }
}

Describe 'test-installer.ps1' -Skip:(!$IsWindows -and $PSVersionTable.PSEdition -eq 'Core') {
    BeforeEach {
        $savedLocal = $env:LOCALAPPDATA
        $env:LOCALAPPDATA = Join-Path $TestDrive "local-$([guid]::NewGuid().ToString('N'))"
        New-Item -ItemType Directory -Path $env:LOCALAPPDATA | Out-Null
        $setup = Join-Path $TestDrive 'setup.exe'
        Set-Content -LiteralPath $setup -Value 'never run'
    }

    AfterEach {
        $env:LOCALAPPDATA = $savedLocal
    }

    It 'refuses to start on an account that holds <what>' -TestCases @(
        @{ what = "Howl's data folder"; path = { Join-Path $env:LOCALAPPDATA $product.DataDir } },
        @{ what = 'a Zipline program folder'; path = { Join-Path $env:LOCALAPPDATA "Programs\$($product.ZiplineName)" } },
        @{ what = "Zipline's data folder"; path = { Join-Path $env:LOCALAPPDATA $product.ZiplineDataDir } }
    ) {
        $existing = & $path
        New-Item -ItemType Directory -Force -Path (Join-Path $existing 'voice') | Out-Null
        Set-Content -LiteralPath (Join-Path $existing 'voice\README') -Value 'the user''s own model'
        $before = @(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Recurse -Force | ForEach-Object FullName)

        { & $testInstaller -Installer $setup -LogDir (Join-Path $TestDrive 'logs') } |
            Should -Throw "Refusing to run:*Found:*$existing*"

        @(Get-ChildItem -LiteralPath $env:LOCALAPPDATA -Recurse -Force | ForEach-Object FullName) | Should -Be $before
        Get-Content -LiteralPath (Join-Path $existing 'voice\README') | Should -Be 'the user''s own model'
    }
}
