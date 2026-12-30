<#
.SYNOPSIS
Installs fastgate from its GitHub Releases on Windows, or updates it.

.DESCRIPTION
One-line install in PowerShell 5.1 or 7:
  irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1 | iex

With options:
  & ([scriptblock]::Create((irm https://raw.githubusercontent.com/sidhanthapoddar99/fastgate/main/install.ps1))) -Version 0.9.2 -To "$HOME\bin"

Picks the Windows x86_64 or arm64 archive, verifies its SHA-256 against the release's SHA256SUMS,
starts the new program once, and only then puts it in place. Any failure leaves an existing
fastgate.exe untouched.
#>
[CmdletBinding()]
param(
    [string]$Version = '',
    [string]$To = '',
    [string]$From = '',
    [switch]$Yes,
    [switch]$Help
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$script:Repo = 'https://github.com/sidhanthapoddar99/fastgate'
$script:Api = 'https://api.github.com/repos/sidhanthapoddar99/fastgate/releases?per_page=100'

function Write-Usage {
    @'
Installs fastgate on Windows, or updates it.

Usage: install.ps1 [-Version X.Y.Z] [-To FOLDER] [-From URL_OR_DIR] [-Yes] [-Help]

  -Version X.Y.Z    the version to install (default: newest release with a Windows build)
  -To FOLDER        the folder for fastgate.exe (default: %USERPROFILE%\.local\bin)
  -From URL_OR_DIR  a folder or URL laid out as GitHub's releases: download/v<version>/,
                    latest/download/ and list.json
  -Yes              ask nothing: keep existing settings and recommended defaults
  -Help             show this help

Systems: Windows 10 or newer on x86_64 and arm64 (PowerShell 5.1 and 7).
'@ | Write-Output
}

function Get-InstallError {
    param([string]$Message)
    return [System.InvalidOperationException]::new("fastgate install: $Message")
}

function Enable-Tls12 {
    if ($PSVersionTable.PSVersion.Major -lt 6) {
        [Net.ServicePointManager]::SecurityProtocol =
            [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    }
}

function Invoke-NativeCapture {
    param([string]$Exe, [string[]]$Arguments)
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $text = (& $Exe @Arguments 2>&1 | Out-String).Trim()
        return @{ ExitCode = $LASTEXITCODE; Output = $text }
    } finally {
        $ErrorActionPreference = $prev
    }
}

function Resolve-ArchName {
    param([string]$Raw)
    if ([string]::IsNullOrWhiteSpace($Raw)) { return '' }
    switch -Regex ($Raw.Trim()) {
        '^(ARM64|AARCH64|ARMv8)' { return 'aarch64' }
        '^(AMD64|X64|X86_64)$'   { return 'x86_64' }
        default                  { return '' }
    }
}

function Get-FastgateTarget {
    param([string]$ArchOverride = '')
    if (-not [string]::IsNullOrWhiteSpace($ArchOverride)) {
        $mapped = Resolve-ArchName -Raw $ArchOverride
        if ($mapped) { return "$mapped-pc-windows-msvc" }
        throw (Get-InstallError "there is no build for the processor $ArchOverride; build it from the source: $script:Repo")
    }
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($env:PROCESSOR_ARCHITEW6432) { $candidates.Add($env:PROCESSOR_ARCHITEW6432) }
    try {
        $regPath = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
        if (Test-Path -LiteralPath $regPath) {
            $regArch = (Get-ItemProperty -LiteralPath $regPath -Name 'PROCESSOR_ARCHITECTURE' -ErrorAction Stop).PROCESSOR_ARCHITECTURE
            if ($regArch) { $candidates.Add([string]$regArch) }
        }
    } catch { $null = $_ }
    try {
        $osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        if ($osArch) { $candidates.Add($osArch) }
    } catch { $null = $_ }
    if ($env:PROCESSOR_ARCHITECTURE) { $candidates.Add($env:PROCESSOR_ARCHITECTURE) }
    if ($env:PROCESSOR_IDENTIFIER -and ($env:PROCESSOR_IDENTIFIER -match 'ARM64|ARMv8')) {
        $candidates.Add('ARM64')
    }
    foreach ($raw in $candidates) {
        $mapped = Resolve-ArchName -Raw $raw
        if ($mapped) { return "$mapped-pc-windows-msvc" }
    }
    $reported = if ($candidates.Count -gt 0) { $candidates[0] } else { 'unknown' }
    throw (Get-InstallError "there is no build for the processor $reported; build it from the source: $script:Repo")
}

function Resolve-LocalPath {
    param([string]$Location)
    if ($Location -match '^file://') { return ([System.Uri]$Location).LocalPath }
    if ($Location -notmatch '^https?://') { return $Location }
    return $null
}

function Join-Location {
    param([string]$Base, [string]$Child)
    $local = Resolve-LocalPath -Location $Base
    if ($null -ne $local) {
        return Join-Path -Path $local -ChildPath ($Child -replace '/', [IO.Path]::DirectorySeparatorChar)
    }
    return "$($Base.TrimEnd('/'))/$($Child.TrimStart('/'))"
}

function Invoke-HttpOnce {
    param([string]$Url, [string]$BearerToken = '')
    $current = $Url
    $redirects = New-Object System.Collections.Generic.List[string]
    for ($hop = 0; $hop -lt 10; $hop++) {
        $req = [System.Net.HttpWebRequest]::Create($current)
        $req.AllowAutoRedirect = $false
        $req.UserAgent = 'fastgate-install'
        $req.Timeout = 30000
        if ($BearerToken -and ($hop -eq 0)) {
            $req.Headers.Add('Authorization', "Bearer $BearerToken")
        }
        $resp = $req.GetResponse()
        try {
            $code = [int]$resp.StatusCode
            if ($code -in @(301, 302, 303, 307, 308)) {
                $loc = $resp.Headers['Location']
                if (-not $loc) { throw (Get-InstallError "redirect with no Location from $current") }
                $current = ([System.Uri]::new([System.Uri]$current, $loc)).AbsoluteUri
                $redirects.Add($current)
                continue
            }
            $reader = New-Object System.IO.StreamReader($resp.GetResponseStream(), [System.Text.Encoding]::UTF8)
            try { $body = $reader.ReadToEnd() } finally { $reader.Dispose() }
            return @{ Found = $true; Content = $body; Redirects = $redirects.ToArray() }
        } finally {
            $resp.Close()
        }
    }
    throw (Get-InstallError "too many redirects for $Url")
}

function Invoke-HttpText {
    param([string]$Url, [string]$BearerToken = '')
    Enable-Tls12
    $lastError = $null
    for ($attempt = 1; $attempt -le 3; $attempt++) {
        try {
            return Invoke-HttpOnce -Url $Url -BearerToken $BearerToken
        } catch [System.Net.WebException] {
            $resp = $_.Exception.Response
            if ($resp -and ([int]$resp.StatusCode -eq 404)) {
                return @{ Found = $false; Content = ''; Redirects = @() }
            }
            $lastError = $_.Exception.Message
        } catch {
            $lastError = $_.Exception.Message
        }
    }
    throw (Get-InstallError "could not download ${Url}: $lastError")
}

function Invoke-Probe {
    param([string]$Location, [string]$BearerToken = '')
    $local = Resolve-LocalPath -Location $Location
    if ($null -ne $local) {
        if (-not (Test-Path -LiteralPath $local -PathType Leaf)) {
            return @{ Found = $false; Content = ''; Redirects = @() }
        }
        $text = [System.IO.File]::ReadAllText($local, [System.Text.Encoding]::UTF8)
        return @{ Found = $true; Content = $text; Redirects = @() }
    }
    return Invoke-HttpText -Url $Location -BearerToken $BearerToken
}

function Get-RedirectedVersion {
    param([string[]]$Redirects)
    $found = ''
    foreach ($url in $Redirects) {
        if ($url -match '/download/v([0-9]+\.[0-9]+\.[0-9]+)/SHA256SUMS$') {
            $found = $Matches[1]
        }
    }
    return $found
}

function Find-ReleaseSum {
    param([string]$SumsText, [string]$Archive)
    foreach ($line in ($SumsText -split "`r?`n")) {
        if ($line -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
            if ($Matches[2].Trim() -eq $Archive) {
                return $Matches[1].ToLowerInvariant()
            }
        }
    }
    return $null
}

function Get-ReleaseTagList {
    param([string]$From, [string]$Api)
    $token = ''
    $listUrl = if ($From) {
        Join-Location -Base $From -Child 'list.json'
    } else {
        if ($env:GITHUB_TOKEN) { $token = $env:GITHUB_TOKEN }
        $Api
    }
    $res = Invoke-Probe -Location $listUrl -BearerToken $token
    if (-not $res.Found) {
        $hint = if (-not $From -and -not $token) { '; with GITHUB_TOKEN set, GitHub allows more requests' } else { '' }
        throw (Get-InstallError "could not list the releases at $listUrl$hint")
    }
    if ([string]::IsNullOrWhiteSpace($res.Content)) {
        return @()
    }
    $parsed = ConvertFrom-Json -InputObject $res.Content
    $versions = New-Object System.Collections.Generic.List[version]
    foreach ($item in $parsed) {
        if ($null -eq $item) { continue }
        $isDraft = ($null -ne $item.PSObject.Properties['draft']) -and [bool]$item.draft
        $isPre = ($null -ne $item.PSObject.Properties['prerelease']) -and [bool]$item.prerelease
        if ($isDraft -or $isPre) { continue }
        $tagProp = $item.PSObject.Properties['tag_name']
        if (($null -ne $tagProp) -and ($tagProp.Value -match '^v([0-9]+\.[0-9]+\.[0-9]+)$')) {
            $versions.Add([version]$Matches[1])
        }
    }
    $sorted = @($versions | Sort-Object -Descending -Unique)
    return @($sorted | ForEach-Object { "v$($_.ToString())" })
}

function Find-ReleaseInList {
    param([string]$Releases, [string]$From, [string]$Api, [string]$Archive, [string]$Target)
    $tags = @(Get-ReleaseTagList -From $From -Api $Api)
    if ($tags.Count -eq 0) { throw (Get-InstallError 'found no release of fastgate') }
    $newest = ''
    foreach ($tag in $tags) {
        $base = Join-Location -Base $Releases -Child "download/$tag"
        $probe = Invoke-Probe -Location (Join-Location -Base $base -Child 'SHA256SUMS')
        if (-not $probe.Found) { continue }
        if (-not $newest) { $newest = $tag }
        $sum = Find-ReleaseSum -SumsText $probe.Content -Archive $Archive
        if ($sum) {
            $ver = $tag.TrimStart('v')
            $note = if ($tag -ne $newest) { "fastgate $($newest.TrimStart('v')) has no Windows build; installing $ver" } else { '' }
            return @{ Version = $ver; Base = $base; Sum = $sum; Note = $note }
        }
    }
    throw (Get-InstallError "no release of fastgate has a file for $Target; build it from the source: $script:Repo")
}

function Resolve-Release {
    param([string]$Version, [string]$Releases, [string]$From, [string]$Api, [string]$Archive, [string]$Target)
    if ($Version) {
        $ver = $Version.TrimStart('v')
        $base = Join-Location -Base $Releases -Child "download/v$ver"
        $probe = Invoke-Probe -Location (Join-Location -Base $base -Child 'SHA256SUMS')
        if (-not $probe.Found) {
            throw (Get-InstallError "there is no release $ver with a SHA256SUMS at $base")
        }
        $sum = Find-ReleaseSum -SumsText $probe.Content -Archive $Archive
        if (-not $sum) {
            throw (Get-InstallError "fastgate $ver has no Windows build ($Archive); pick another version with -Version")
        }
        return @{ Version = $ver; Base = $base; Sum = $sum; Note = '' }
    }
    $latest = Invoke-Probe -Location (Join-Location -Base $Releases -Child 'latest/download/SHA256SUMS')
    if ($latest.Found) {
        $sum = Find-ReleaseSum -SumsText $latest.Content -Archive $Archive
        if ($sum) {
            $ver = Get-RedirectedVersion -Redirects $latest.Redirects
            $base = if ($ver) {
                Join-Location -Base $Releases -Child "download/v$ver"
            } else {
                Join-Location -Base $Releases -Child 'latest/download'
            }
            return @{ Version = $ver; Base = $base; Sum = $sum; Note = '' }
        }
    }
    return Find-ReleaseInList -Releases $Releases -From $From -Api $Api -Archive $Archive -Target $Target
}

function Save-Archive {
    param([string]$Location, [string]$OutFile)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $local = Resolve-LocalPath -Location $Location
    if ($null -ne $local) {
        if (-not (Test-Path -LiteralPath $local -PathType Leaf)) {
            throw (Get-InstallError "could not download $Location")
        }
        Copy-Item -LiteralPath $local -Destination $OutFile -Force
    } else {
        Enable-Tls12
        $prevProgress = $ProgressPreference
        $ProgressPreference = 'SilentlyContinue'
        try {
            $lastError = $null
            for ($attempt = 1; $attempt -le 3; $attempt++) {
                try {
                    Invoke-WebRequest -UseBasicParsing -Uri $Location -OutFile $OutFile
                    $lastError = $null
                    break
                } catch { $lastError = $_.Exception.Message }
            }
            if ($null -ne $lastError) { throw (Get-InstallError "could not download ${Location}: $lastError") }
        } finally {
            $ProgressPreference = $prevProgress
        }
    }
    $sw.Stop()
    return @{ MiB = (Get-Item -LiteralPath $OutFile).Length / 1048576.0; Seconds = $sw.Elapsed.TotalSeconds }
}

function Get-AsidePath {
    param([string]$Dir)
    $first = Join-Path -Path $Dir -ChildPath ".fastgate-old-$PID.exe"
    if (-not (Test-Path -LiteralPath $first)) { return $first }
    for ($i = 1; $i -lt 10000; $i++) {
        $candidate = Join-Path -Path $Dir -ChildPath ".fastgate-old-$PID-$i.exe"
        if (-not (Test-Path -LiteralPath $candidate)) { return $candidate }
    }
    return $first
}

# A virus scanner can hold a program for a moment after it was written or started, and Windows
# refuses to move it until then.
function Move-Program {
    param([string]$From, [string]$To)
    for ($attempt = 1; $attempt -le 20; $attempt++) {
        try {
            Move-Item -LiteralPath $From -Destination $To -ErrorAction Stop
            return
        } catch [System.IO.IOException] {
            if ($attempt -eq 20 -or -not (Test-Path -LiteralPath $From)) { throw }
            Start-Sleep -Milliseconds 250
        }
    }
}

function Move-ProgramIntoPlace {
    param([string]$Staged, [string]$Dest)
    if (-not (Test-Path -LiteralPath $Dest)) {
        Move-Program -From $Staged -To $Dest
        return
    }
    $aside = Get-AsidePath -Dir (Split-Path -Parent $Dest)
    Move-Program -From $Dest -To $aside
    try {
        Move-Program -From $Staged -To $Dest
    } catch {
        $err = $_
        try {
            Move-Program -From $aside -To $Dest
        } catch {
            throw (Get-InstallError "could not replace $Dest ($err); the old program is at $aside")
        }
        throw (Get-InstallError "could not replace $Dest; end the fastgate that is running, then try again ($err)")
    }
    Remove-Item -LiteralPath $aside -Force -ErrorAction SilentlyContinue
}

function Write-PathHint {
    param([string]$Dir, [string]$Dest)
    $found = Get-Command fastgate -ErrorAction SilentlyContinue
    if ($null -eq $found) {
        Write-Output "Add $Dir to your PATH to start it by its name:"
        Write-Output '  For this session:'
        Write-Output "    `$env:Path = `"$Dir;`$env:Path`""
        Write-Output '  For future sessions:'
        Write-Output "    [Environment]::SetEnvironmentVariable('Path', `"$Dir;`" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
        return
    }
    $resolvedFound = [System.IO.Path]::GetFullPath($found.Source)
    $resolvedDest = [System.IO.Path]::GetFullPath($Dest)
    if (-not $resolvedFound.Equals($resolvedDest, [System.StringComparison]::OrdinalIgnoreCase)) {
        Write-Output "Your PATH finds another fastgate first: $($found.Source)"
    }
}

function Resolve-InstallDir {
    param([string]$To)
    if ($To) { return $To }
    $homeDir = if ($env:USERPROFILE) { $env:USERPROFILE } else { $HOME }
    if (-not $homeDir) { throw (Get-InstallError 'USERPROFILE is not set, so give a folder with -To') }
    return Join-Path -Path $homeDir -ChildPath (Join-Path -Path '.local' -ChildPath 'bin')
}

function Install-Fastgate {
    param(
        [string]$Version = '',
        [string]$To = '',
        [string]$From = '',
        [switch]$Yes,
        [switch]$Help,
        [string]$TargetOverride = ''
    )
    if ($Help) { Write-Usage; return }
    $destDir = Resolve-InstallDir -To $To
    $cleanFrom = $From.TrimEnd('/', '\')
    $releases = if ($cleanFrom) { $cleanFrom } else { "$script:Repo/releases" }
    $target = if ($TargetOverride) { $TargetOverride } else { Get-FastgateTarget }
    $archive = "fastgate-$target.zip"
    $program = 'fastgate.exe'

    $work = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("fastgate-install-$PID-" + [System.Guid]::NewGuid().ToString('N'))
    $staged = ''
    try {
        New-Item -ItemType Directory -Path $work -Force | Out-Null
        $rel = Resolve-Release -Version $Version -Releases $releases -From $cleanFrom -Api $script:Api -Archive $archive -Target $target
        if ($rel.Note) { Write-Output $rel.Note }
        $verLabel = if ($rel.Version) { $rel.Version } else { '(newest)' }
        Write-Output "Installing fastgate $verLabel for Windows $(($target -split '-')[0]) in $destDir"

        $archivePath = Join-Path -Path $work -ChildPath $archive
        $dl = Save-Archive -Location (Join-Location -Base $rel.Base -Child $archive) -OutFile $archivePath
        Write-Output ([string]::Format([System.Globalization.CultureInfo]::InvariantCulture, 'ok downloaded {0:F1} MiB in {1:F1} s', $dl.MiB, $dl.Seconds))

        $have = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($have -ne $rel.Sum) {
            throw (Get-InstallError "$archive is not the file the release names: its SHA-256 is $have, not $($rel.Sum)")
        }
        Write-Output 'ok SHA-256 matches the release'

        $unpacked = Join-Path -Path $work -ChildPath 'unpacked'
        Expand-Archive -LiteralPath $archivePath -DestinationPath $unpacked -Force
        $bin = Join-Path -Path $unpacked -ChildPath $program
        if (-not (Test-Path -LiteralPath $bin -PathType Leaf)) {
            throw (Get-InstallError "could not unpack $program from $archive")
        }

        New-Item -ItemType Directory -Path $destDir -Force | Out-Null
        $staged = Join-Path -Path $destDir -ChildPath ".fastgate-install-$PID.exe"
        Copy-Item -LiteralPath $bin -Destination $staged -Force

        $check = Invoke-NativeCapture -Exe $staged -Arguments @('--version')
        if ($check.ExitCode -ne 0) { throw (Get-InstallError "the program does not start here: $($check.Output)") }
        if (-not $rel.Version) {
            Write-Output "could not read the newest release's version, so it was not checked against the program's"
        } elseif ($check.Output -ne "fastgate $($rel.Version)") {
            throw (Get-InstallError "the release holds $($check.Output), not $($rel.Version)")
        }

        $dest = Join-Path -Path $destDir -ChildPath $program
        Move-ProgramIntoPlace -Staged $staged -Dest $dest
        $staged = ''
        Write-Output "ok installed $($check.Output) in $destDir"
        Write-Output ''

        $greetArgs = @('setup', '--welcome')
        if ($Yes) { $greetArgs += '--yes' }
        $prev = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & $dest @greetArgs
            $greetExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prev
        }
        if ($greetExit -ne 0) {
            Write-Output 'Run `fastgate setup` to pick the theme and settings; the recommended ones are in use.'
        }
        Write-PathHint -Dir $destDir -Dest $dest
    } finally {
        if ($staged -and (Test-Path -LiteralPath $staged)) {
            Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
        }
        if (Test-Path -LiteralPath $work) {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

# The last statement starts it, so a download that breaks off runs nothing.
if ($MyInvocation.InvocationName -ne '.') {
    Install-Fastgate -Version $Version -To $To -From $From -Yes:$Yes -Help:$Help
}
