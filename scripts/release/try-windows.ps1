<#
.SYNOPSIS
Tries a built Windows fastgate archive without Git Bash: install.ps1 and fastgate update from local files.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$DistDir,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Target
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Exit-Try {
    param([string]$Message)
    [Console]::Error.WriteLine("x $Message")
    exit 1
}

function Invoke-Native {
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

function Write-ChecksumFile {
    param([string]$Dir, [string]$ArchiveName)
    $path = Join-Path -Path $Dir -ChildPath $ArchiveName
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText((Join-Path -Path $Dir -ChildPath 'SHA256SUMS'), "$hash  $ArchiveName`n")
}

function Assert-Output {
    param([string]$Exe, [string[]]$Arguments, [string]$Expected)
    $res = Invoke-Native -Exe $Exe -Arguments $Arguments
    if ($res.ExitCode -ne 0) {
        Exit-Try "$Exe $($Arguments -join ' ') exited with $($res.ExitCode): $($res.Output)"
    }
    if ($res.Output -ne $Expected) {
        Exit-Try "$Exe $($Arguments -join ' ') said '$($res.Output)', expected '$Expected'"
    }
}

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$installer = Join-Path -Path $root -ChildPath 'install.ps1'
$archiveName = "fastgate-$Target.zip"
$archiveSrc = Join-Path -Path (Resolve-Path -LiteralPath $DistDir).Path -ChildPath $archiveName
if (-not (Test-Path -LiteralPath $archiveSrc -PathType Leaf)) {
    Exit-Try "missing archive $archiveSrc"
}

$keepWork = [bool]$env:TRY_WINDOWS_WORK
$work = if ($keepWork) {
    $env:TRY_WINDOWS_WORK
} else {
    Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("fastgate-try-win-$PID-" + [System.Guid]::NewGuid().ToString('N'))
}
New-Item -ItemType Directory -Path $work -Force | Out-Null

try {
    $fromDir = Join-Path -Path $work -ChildPath 'from'
    $relDir = Join-Path -Path $fromDir -ChildPath "download\v$Version"
    New-Item -ItemType Directory -Path $relDir -Force | Out-Null
    Copy-Item -LiteralPath $archiveSrc -Destination (Join-Path -Path $relDir -ChildPath $archiveName) -Force
    Write-ChecksumFile -Dir $relDir -ArchiveName $archiveName

    $binDir = Join-Path -Path $work -ChildPath 'bin'
    $homeDir = Join-Path -Path $work -ChildPath 'home'
    $env:FASTGATE_HOME = $homeDir

    # 1. Install with install.ps1 under this PowerShell (Windows PowerShell 5.1 on GitHub runners).
    $installOut = (& $installer -From $fromDir -Version $Version -To $binDir -Yes | Out-String)
    Write-Output $installOut
    $installed = Join-Path -Path $binDir -ChildPath 'fastgate.exe'
    Assert-Output -Exe $installed -Arguments @('--version') -Expected "fastgate $Version"
    if (-not (Test-Path -LiteralPath (Join-Path -Path $homeDir -ChildPath 'VERSION')) -or
        -not (Test-Path -LiteralPath (Join-Path -Path $homeDir -ChildPath 'fastgate.yaml'))) {
        Exit-Try "install.ps1 did not create the home in $homeDir"
    }
    if ($installOut -notmatch 'PATH') {
        Exit-Try 'install.ps1 did not print PATH instructions when install dir is off PATH'
    }

    # 2. Walk-back in PowerShell 5.1: latest/download has no Windows file, list.json names a newer
    # Linux-only release and the older release that has Windows; install.ps1 installs the older one
    # and prints its walk-back note.
    $walkFrom = Join-Path -Path $work -ChildPath 'walk-from'
    $walkLatest = Join-Path -Path $walkFrom -ChildPath 'latest\download'
    $walkNewer = Join-Path -Path $walkFrom -ChildPath 'download\v99.0.0'
    $walkOlder = Join-Path -Path $walkFrom -ChildPath "download\v$Version"
    New-Item -ItemType Directory -Path $walkLatest, $walkNewer, $walkOlder -Force | Out-Null
    $linuxOnly = "$('c' * 64)  fastgate-x86_64-unknown-linux-gnu.tar.gz`n"
    [System.IO.File]::WriteAllText((Join-Path -Path $walkLatest -ChildPath 'SHA256SUMS'), $linuxOnly)
    [System.IO.File]::WriteAllText((Join-Path -Path $walkNewer -ChildPath 'SHA256SUMS'), $linuxOnly)
    Copy-Item -LiteralPath $archiveSrc -Destination (Join-Path -Path $walkOlder -ChildPath $archiveName) -Force
    Write-ChecksumFile -Dir $walkOlder -ArchiveName $archiveName
    $walkList = '[{"tag_name":"v99.0.0","draft":false,"prerelease":false},{"tag_name":"v' + $Version + '","draft":false,"prerelease":false}]'
    [System.IO.File]::WriteAllText((Join-Path -Path $walkFrom -ChildPath 'list.json'), $walkList)
    $binWalk = Join-Path -Path $work -ChildPath 'bin-walk'
    $walkOut = (& $installer -From $walkFrom -To $binWalk -Yes | Out-String)
    if ($walkOut -notmatch "fastgate 99\.0\.0 has no Windows build; installing $([regex]::Escape($Version))") {
        Exit-Try "walk-back install did not print expected note: $walkOut"
    }
    Assert-Output -Exe (Join-Path -Path $binWalk -ChildPath 'fastgate.exe') -Arguments @('--version') -Expected "fastgate $Version"

    # 3. A failed install.ps1 (wrong SHA-256) leaves the installed fastgate.exe untouched.
    $badDir = Join-Path -Path $work -ChildPath 'bad'
    $badRel = Join-Path -Path $badDir -ChildPath "download\v$Version"
    New-Item -ItemType Directory -Path $badRel -Force | Out-Null
    Copy-Item -LiteralPath $archiveSrc -Destination (Join-Path -Path $badRel -ChildPath $archiveName) -Force
    [System.IO.File]::WriteAllText((Join-Path -Path $badRel -ChildPath 'SHA256SUMS'), "$('a' * 64)  $archiveName`n")
    $failed = $false
    try {
        & $installer -From $badDir -Version $Version -To $binDir -Yes | Out-Null
    } catch {
        $failed = $true
    }
    if (-not $failed) {
        Exit-Try 'install.ps1 accepted a release with a wrong SHA-256'
    }
    Assert-Output -Exe $installed -Arguments @('--version') -Expected "fastgate $Version"

    # 4. Also verify install.ps1 under PowerShell 7 (pwsh) when available.
    $pwsh = Get-Command pwsh -ErrorAction SilentlyContinue
    if ($null -ne $pwsh) {
        $binPwsh = Join-Path -Path $work -ChildPath 'bin-pwsh'
        $pwshRes = Invoke-Native -Exe $pwsh.Source -Arguments @('-NoProfile', '-File', $installer, '-From', $fromDir, '-Version', $Version, '-To', $binPwsh, '-Yes')
        if ($pwshRes.ExitCode -ne 0) {
            Exit-Try "install.ps1 under pwsh failed: $($pwshRes.Output)"
        }
        Assert-Output -Exe (Join-Path -Path $binPwsh -ChildPath 'fastgate.exe') -Arguments @('--version') -Expected "fastgate $Version"
    }

    # 5. Self-update from the built release to a local newer release (99.0.0) without any published release.
    $nextVersion = '99.0.0'
    $stubDir = Join-Path -Path $work -ChildPath 'stub'
    New-Item -ItemType Directory -Path $stubDir -Force | Out-Null
    $stubSrc = Join-Path -Path $stubDir -ChildPath 'stub.rs'
    $stubExe = Join-Path -Path $stubDir -ChildPath 'fastgate.exe'
    [System.IO.File]::WriteAllText($stubSrc, "fn main() { println!(`"fastgate $nextVersion`"); }`n")
    $rustcRes = Invoke-Native -Exe 'rustc' -Arguments @($stubSrc, '-o', $stubExe)
    if ($rustcRes.ExitCode -ne 0) {
        Exit-Try "rustc failed to build update stub: $($rustcRes.Output)"
    }

    $updateFrom = Join-Path -Path $work -ChildPath 'update-from'
    $nextRel = Join-Path -Path $updateFrom -ChildPath "download\v$nextVersion"
    $badUpdateRel = Join-Path -Path $updateFrom -ChildPath 'download\v99.0.1'
    New-Item -ItemType Directory -Path $nextRel -Force | Out-Null
    New-Item -ItemType Directory -Path $badUpdateRel -Force | Out-Null
    $nextZip = Join-Path -Path $nextRel -ChildPath $archiveName
    Compress-Archive -LiteralPath $stubExe -DestinationPath $nextZip -Force
    Write-ChecksumFile -Dir $nextRel -ArchiveName $archiveName
    Copy-Item -LiteralPath $nextZip -Destination (Join-Path -Path $badUpdateRel -ChildPath $archiveName) -Force
    [System.IO.File]::WriteAllText((Join-Path -Path $badUpdateRel -ChildPath 'SHA256SUMS'), "$('b' * 64)  $archiveName`n")
    $listJson = '[{"tag_name":"v' + $nextVersion + '","draft":false,"prerelease":false}]'
    [System.IO.File]::WriteAllText((Join-Path -Path $updateFrom -ChildPath 'list.json'), $listJson)

    $updateBin = Join-Path -Path $work -ChildPath 'update-bin'
    New-Item -ItemType Directory -Path $updateBin -Force | Out-Null
    $updating = Join-Path -Path $updateBin -ChildPath 'fastgate.exe'
    Copy-Item -LiteralPath $installed -Destination $updating -Force

    $env:FASTGATE_RELEASES = $updateFrom

    # 4a. Failed update (bad SHA-256) leaves the installed program untouched and runnable.
    $badRes = Invoke-Native -Exe $updating -Arguments @('update', '99.0.1')
    if ($badRes.ExitCode -eq 0) {
        Exit-Try "fastgate update 99.0.1 succeeded despite bad SHA-256: $($badRes.Output)"
    }
    Assert-Output -Exe $updating -Arguments @('--version') -Expected "fastgate $Version"
    if (Test-Path -LiteralPath (Join-Path -Path $updateBin -ChildPath '.fastgate-update')) {
        Exit-Try 'failed update left .fastgate-update behind'
    }

    # 4b. Valid self-update puts the running exe aside and installs 99.0.0.
    $updRes = Invoke-Native -Exe $updating -Arguments @('update')
    Write-Output $updRes.Output
    if ($updRes.ExitCode -ne 0) {
        Exit-Try "fastgate update failed with $($updRes.ExitCode): $($updRes.Output)"
    }
    Assert-Output -Exe $updating -Arguments @('--version') -Expected "fastgate $nextVersion"
    if (Test-Path -LiteralPath (Join-Path -Path $updateBin -ChildPath '.fastgate-update')) {
        Exit-Try 'update left .fastgate-update behind'
    }
    $asideFiles = @(Get-ChildItem -LiteralPath $updateBin -Filter '.fastgate-old-*' -Force)
    if ($asideFiles.Count -lt 1) {
        Exit-Try 'Windows update did not put the running program aside'
    }

    # 6. Next start of real fastgate.exe clears leftover .fastgate-old-* files.
    $staleAside = Join-Path -Path $binDir -ChildPath '.fastgate-old-99999.exe'
    Copy-Item -LiteralPath $asideFiles[0].FullName -Destination $staleAside -Force
    Assert-Output -Exe $installed -Arguments @('--version') -Expected "fastgate $Version"
    if (Test-Path -LiteralPath $staleAside) {
        Exit-Try 'next start of fastgate.exe did not clear .fastgate-old-*'
    }

    Write-Output "ok fastgate $Version install.ps1 and self-update passed on $Target"
} finally {
    if (-not $keepWork -and (Test-Path -LiteralPath $work)) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
