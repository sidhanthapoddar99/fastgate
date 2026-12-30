<#
.SYNOPSIS
Unit tests for install.ps1 (runs on PowerShell 7 on Linux/macOS/Windows and PowerShell 5.1 on Windows).
#>
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
. (Join-Path -Path $root -ChildPath 'install.ps1')

$script:Passed = 0

function Assert-Equal {
    param($Actual, $Expected, [string]$Label)
    if ($Actual -ne $Expected) {
        throw "FAIL [$Label]: got '$Actual', expected '$Expected'"
    }
    $script:Passed++
}

function Assert-Error {
    param([scriptblock]$Block, [string]$Pattern, [string]$Label)
    $threw = $false
    $msg = ''
    try {
        & $Block | Out-Null
    } catch {
        $threw = $true
        $msg = $_.Exception.Message
    }
    if (-not $threw) { throw "FAIL [$Label]: expected exception matching '$Pattern'" }
    if ($msg -notmatch $Pattern) { throw "FAIL [$Label]: '$msg' did not match '$Pattern'" }
    $script:Passed++
}

$work = Join-Path -Path ([System.IO.Path]::GetTempPath()) -ChildPath ("fg-ps1-test-$PID-" + [System.Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work -Force | Out-Null

try {
    # 1. Architecture mapping
    Assert-Equal (Get-FastgateTarget -ArchOverride 'AMD64') 'x86_64-pc-windows-msvc' 'amd64'
    Assert-Equal (Get-FastgateTarget -ArchOverride 'X64') 'x86_64-pc-windows-msvc' 'x64'
    Assert-Equal (Get-FastgateTarget -ArchOverride 'ARM64') 'aarch64-pc-windows-msvc' 'arm64'
    Assert-Equal (Get-FastgateTarget -ArchOverride 'Arm64') 'aarch64-pc-windows-msvc' 'Arm64'
    Assert-Equal (Get-FastgateTarget -ArchOverride 'ARMv8 (64-bit)') 'aarch64-pc-windows-msvc' 'ARMv8'
    Assert-Error { Get-FastgateTarget -ArchOverride 'x86' } 'no build for the processor x86' 'x86 refused'

    # 2. SHA256SUMS parsing
    $sumA = 'A' * 64
    $sumB = 'b' * 64
    $sums = "$sumA  other-fastgate.zip`n$sumB *fastgate-x86_64-pc-windows-msvc.zip`nnot-a-sum  bad.zip`n"
    Assert-Equal (Find-ReleaseSum -SumsText $sums -Archive 'fastgate-x86_64-pc-windows-msvc.zip') $sumB 'star prefix'
    Assert-Equal (Find-ReleaseSum -SumsText $sums -Archive 'other-fastgate.zip') ($sumA.ToLowerInvariant()) 'lowercased'
    Assert-Equal (Find-ReleaseSum -SumsText $sums -Archive 'fastgate.zip') $null 'no partial match'
    Assert-Equal (Find-ReleaseSum -SumsText $sums -Archive 'bad.zip') $null 'invalid hex rejected'

    # 3. Redirect version extraction
    $redirects = @(
        'https://github.com/sidhanthapoddar99/fastgate/releases/download/v0.9.1/SHA256SUMS',
        'https://objects.githubusercontent.com/abc123?sig=xyz'
    )
    Assert-Equal (Get-RedirectedVersion -Redirects $redirects) '0.9.1' 'extracts version before store redirect'
    Assert-Equal (Get-RedirectedVersion -Redirects @('https://objects.githubusercontent.com/abc')) '' 'no version in store redirect'

    # 4. Release listing and walk-back
    $from = Join-Path -Path $work -ChildPath 'releases'
    $v91 = Join-Path -Path $from -ChildPath 'download/v0.9.1'
    $v92 = Join-Path -Path $from -ChildPath 'download/v0.9.2'
    $v100 = Join-Path -Path $from -ChildPath 'download/v0.10.0'
    New-Item -ItemType Directory -Path $v91, $v92, $v100 -Force | Out-Null
    [System.IO.File]::WriteAllText((Join-Path -Path $v91 -ChildPath 'SHA256SUMS'), "$sumB  fastgate-x86_64-pc-windows-msvc.zip`n")
    [System.IO.File]::WriteAllText((Join-Path -Path $v92 -ChildPath 'SHA256SUMS'), "$sumB  fastgate-x86_64-unknown-linux-gnu.tar.gz`n")
    # v0.10.0 has no SHA256SUMS so it is passed over.
    $list = '[{"tag_name":"v0.11.0","draft":true},{"tag_name":"v0.10.1","prerelease":true},{"tag_name":"v0.9.3-rc.1"},{"tag_name":"v0.9.1"},{"tag_name":"v0.9.2","draft":false,"prerelease":false},{"tag_name":"v0.10.0"}]'
    [System.IO.File]::WriteAllText((Join-Path -Path $from -ChildPath 'list.json'), $list)

    $tags = @(Get-ReleaseTagList -From $from -Api '')
    Assert-Equal ($tags -join ',') 'v0.10.0,v0.9.2,v0.9.1' 'semver descending, skips draft/pre/rc'

    $resolved = Resolve-Release -Version '' -Releases $from -From $from -Api '' -Archive 'fastgate-x86_64-pc-windows-msvc.zip' -Target 'x86_64-pc-windows-msvc'
    Assert-Equal $resolved.Version '0.9.1' 'walks back past no-sums and linux-only'
    Assert-Equal $resolved.Note 'fastgate 0.9.2 has no Windows build; installing 0.9.1' 'walk-back note'

    Assert-Error {
        Resolve-Release -Version '0.9.2' -Releases $from -From $from -Api '' -Archive 'fastgate-x86_64-pc-windows-msvc.zip' -Target 'x86_64-pc-windows-msvc'
    } 'fastgate 0.9.2 has no Windows build' 'pinned version without Windows fails'

    $pinned = Resolve-Release -Version 'v0.9.1' -Releases $from -From $from -Api '' -Archive 'fastgate-x86_64-pc-windows-msvc.zip' -Target 'x86_64-pc-windows-msvc'
    Assert-Equal $pinned.Version '0.9.1' 'pinned version strips v'

    # 5. Safe replacement and rollback
    $bin = Join-Path -Path $work -ChildPath 'bin'
    New-Item -ItemType Directory -Path $bin -Force | Out-Null
    $dest = Join-Path -Path $bin -ChildPath 'fastgate.exe'
    $staged = Join-Path -Path $bin -ChildPath '.fastgate-install-1.exe'
    [System.IO.File]::WriteAllText($dest, 'old-exe')
    [System.IO.File]::WriteAllText($staged, 'new-exe')
    Move-ProgramIntoPlace -Staged $staged -Dest $dest
    Assert-Equal ([System.IO.File]::ReadAllText($dest)) 'new-exe' 'replaced cleanly'
    Assert-Equal (@(Get-ChildItem -LiteralPath $bin -Filter '.fastgate-old-*' -Force).Count) 0 'aside cleaned'

    # Missing staged file must restore dest and leave no .fastgate-old-*
    Assert-Error {
        Move-ProgramIntoPlace -Staged (Join-Path -Path $bin -ChildPath 'missing.exe') -Dest $dest
    } 'could not replace' 'missing staged triggers rollback'
    Assert-Equal ([System.IO.File]::ReadAllText($dest)) 'new-exe' 'dest restored after failed move'
    Assert-Equal (@(Get-ChildItem -LiteralPath $bin -Filter '.fastgate-old-*' -Force).Count) 0 'aside restored after rollback'

    # A move that Windows refuses for a moment is tried again. A file in the way gives the same kind of
    # error on every system, and the first wait takes it away.
    $script:Waits = 0
    $inWay = Join-Path -Path $bin -ChildPath 'in-the-way.exe'
    [System.IO.File]::WriteAllText($staged, 'late-exe')
    [System.IO.File]::WriteAllText($inWay, 'held')
    function Start-Sleep {
        param([int]$Milliseconds)
        $script:Waits++
        if ($script:Waits -eq 1) { Remove-Item -LiteralPath $inWay -Force }
    }
    Move-Program -From $staged -To $inWay
    Assert-Equal ([System.IO.File]::ReadAllText($inWay)) 'late-exe' 'a held file is moved at the second try'
    Assert-Equal $script:Waits 1 'one wait was enough'
    [System.IO.File]::WriteAllText($staged, 'never')
    Assert-Error { Move-Program -From $staged -To $inWay } '.' 'a file that stays held ends with the error'
    Assert-Equal $script:Waits 20 'and with a limit'
    Remove-Item -LiteralPath $staged, $inWay -Force
    Remove-Item -LiteralPath Function:\Start-Sleep

    # 6. Aside path avoids collision
    $a1 = Get-AsidePath -Dir $bin
    [System.IO.File]::WriteAllText($a1, 'held')
    $a2 = Get-AsidePath -Dir $bin
    Assert-Equal ($a1 -ne $a2) $true 'aside path increments when occupied'
    Remove-Item -LiteralPath $a1 -Force

    # 7. HTTP two-hop redirect and 404 probe against a local server
    $tcp = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
    $tcp.Start()
    $port = ([System.Net.IPEndPoint]$tcp.LocalEndpoint).Port
    $tcp.Stop()
    $prefix = "http://127.0.0.1:$port/"
    $listener = [System.Net.HttpListener]::new()
    $listener.Prefixes.Add($prefix)
    $listener.Start()
    $rs = [runspacefactory]::CreateRunspace()
    $rs.Open()
    $ps = [powershell]::Create()
    $ps.Runspace = $rs
    $null = $ps.AddScript({
        param($Listener, $Prefix, $Body)
        for ($n = 0; $n -lt 4; $n++) {
            $ctx = $Listener.GetContext()
            $path = $ctx.Request.Url.AbsolutePath
            $res = $ctx.Response
            if ($path -eq '/latest/download/SHA256SUMS') {
                $res.StatusCode = 302
                $res.RedirectLocation = "${Prefix}download/v0.9.1/SHA256SUMS"
            } elseif ($path -eq '/download/v0.9.1/SHA256SUMS') {
                $res.StatusCode = 302
                $res.RedirectLocation = "${Prefix}store/0"
            } elseif ($path -eq '/store/0') {
                $bytes = [System.Text.Encoding]::UTF8.GetBytes($Body)
                $res.StatusCode = 200
                $res.ContentLength64 = $bytes.Length
                $res.OutputStream.Write($bytes, 0, $bytes.Length)
            } else {
                $res.StatusCode = 404
            }
            $res.Close()
        }
    }).AddArgument($listener).AddArgument($prefix).AddArgument("$sumB  fastgate-x86_64-pc-windows-msvc.zip`n")
    $async = $ps.BeginInvoke()
    try {
        $httpRes = Resolve-Release -Version '' -Releases $prefix.TrimEnd('/') -From $prefix.TrimEnd('/') -Api '' -Archive 'fastgate-x86_64-pc-windows-msvc.zip' -Target 'x86_64-pc-windows-msvc'
        Assert-Equal $httpRes.Version '0.9.1' 'HTTP two-hop redirect captures version'
        Assert-Equal $httpRes.Base "$($prefix.TrimEnd('/'))/download/v0.9.1" 'HTTP base pins to redirected release'
        $miss = Invoke-Probe -Location "${prefix}missing"
        Assert-Equal $miss.Found $false 'HTTP 404 returns Found=false'
        $ps.EndInvoke($async) | Out-Null
    } finally {
        $listener.Stop()
        $listener.Close()
        $ps.Dispose()
        $rs.Close()
    }

    # 8. Usage & PATH hint
    $usage = (Install-Fastgate -Help | Out-String)
    Assert-Equal ($usage -match '-Version' -and $usage -match '-To') $true 'help lists options'
    $oldPath = $env:PATH
    try {
        $env:PATH = ''
        $hint = (Write-PathHint -Dir $bin -Dest $dest | Out-String)
        Assert-Equal ($hint -match 'SetEnvironmentVariable' -and $hint -match '\$env:Path') $true 'PATH hint printed'
    } finally {
        $env:PATH = $oldPath
    }

    Write-Output "ok install.ps1 tests passed ($($script:Passed) assertions)"
} finally {
    if (Test-Path -LiteralPath $work) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
