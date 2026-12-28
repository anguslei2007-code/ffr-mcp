#requires -version 5.1
<#
.SYNOPSIS
    ffr one-click deploy (Windows 10/11 x64).

.DESCRIPTION
    1. Locates (or builds with cargo --locked) ffr.exe and verifies it runs
    2. Installs it to %LOCALAPPDATA%\Programs\ffr\ffr.exe and adds that folder to the user PATH
    3. Registers the "ff" MCP server in Claude Desktop's claude_desktop_config.json,
       Codex's ~\.codex\config.toml (edited via TOML parsing and re-verified) and
       CC Switch's mcp_servers table with enabled_codex = 1 (existing files are
       backed up first; other MCP servers are left untouched, and an existing
       [mcp_servers.ff] table is updated in place while preserving its extra keys).

    A harness that is not installed is skipped with a notice and exit code 0:
    no Claude Desktop config dir, no ~\.codex and no CC Switch database are not
    errors. Explicit paths (-ClaudeConfig, -CodexConfig, -CcSwitchDb) must exist,
    and a target that exists but cannot be updated (bad schema, failed write or
    read-back) is always an error. Pass -RequireClaude / -RequireCodex /
    -RequireCcSwitch (or -Strict for all three) to fail when the harness is
    missing, or -PromptMissing to be asked "Skip? [Y/n]" (default Y) instead.

    Python 3.11+ (sqlite3 + tomllib) is needed only for steps that actually edit
    Codex or CC Switch; when both are absent or skipped, Python is not required.

    Sigstore: the installer looks for a cosign binary (FFR_COSIGN or PATH).
    When none is found it prints a notice and continues - `ffr update` then
    verifies SHA-256 only and records sigstore=skipped. -InstallCosign installs
    cosign for you (winget package Sigstore.Cosign when winget is available,
    otherwise cosign-windows-amd64.exe from the latest GitHub release checked
    against cosign_checksums.txt, placed in %LOCALAPPDATA%\Programs\cosign on
    the user PATH), so `ffr update` also verifies the release's Sigstore
    signature.

    Restart Claude Desktop / Codex afterwards to load the server.

.PARAMETER Exe
    Use this ffr.exe instead of building / using the installed copy.

.PARAMETER NoBuild
    Never run cargo; fail if -Exe is not given and no installed copy exists.

.PARAMETER SkipCcSwitch
    Explicitly skip CC Switch registration.

.PARAMETER CcSwitchDb
    Path to CC Switch's SQLite database (default: %USERPROFILE%\.cc-switch\cc-switch.db).
    The database must contain mcp_servers with an enabled_codex column.
    When passed explicitly the file must already exist.

.PARAMETER ClaudeConfig
    Path to Claude Desktop's claude_desktop_config.json. When passed explicitly
    the file must already exist. Without it the standard locations are probed and
    a missing Claude Desktop installation is skipped.

.PARAMETER CodexConfig
    Path to Codex's config.toml (default: %USERPROFILE%\.codex\config.toml).
    When passed explicitly the file or its directory must exist.

.PARAMETER RequireClaude
    Fail instead of skipping when Claude Desktop is not found.

.PARAMETER RequireCodex
    Fail instead of skipping when Codex (~\.codex) is not found.

.PARAMETER RequireCcSwitch
    Fail instead of skipping when CC Switch's database is not found.

.PARAMETER Strict
    Shorthand for -RequireClaude -RequireCodex -RequireCcSwitch.

.PARAMETER PromptMissing
    When a harness is missing, ask "Skip? [Y/n]" (default Y) instead of
    skipping silently. Never prompts unless this switch is passed.

.PARAMETER InstallCosign
    Install the Sigstore cosign CLI when it is not already available
    (FFR_COSIGN or PATH): winget package Sigstore.Cosign first, falling back to
    the official cosign-windows-amd64.exe verified against cosign_checksums.txt
    in %LOCALAPPDATA%\Programs\cosign (added to the user PATH). With cosign
    present, `ffr update` verifies the release's Sigstore signature.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1 -Exe .\target\x86_64-pc-windows-msvc\release\ffr.exe -SkipCodex
#>
param(
    [string]$InstallDir = (Join-Path $env:LOCALAPPDATA 'Programs\ffr'),
    [string]$Exe = '',
    [switch]$NoBuild,
    [string]$ClaudeConfig = '',
    [string]$CodexConfig = '',
    [switch]$SkipClaude,
    [switch]$SkipCodex,
    [switch]$SkipPath,
    [switch]$SkipCcSwitch,
    [string]$CcSwitchDb = '',
    [switch]$RequireClaude,
    [switch]$RequireCodex,
    [switch]$RequireCcSwitch,
    [switch]$Strict,
    [switch]$PromptMissing,
    [switch]$InstallCosign
)

$ErrorActionPreference = 'Stop'
if ($Strict) {
    $RequireClaude = $true
    $RequireCodex = $true
    $RequireCcSwitch = $true
}
if ($SkipClaude -and $RequireClaude) { throw 'Parameters -SkipClaude and -RequireClaude are mutually exclusive.' }
if ($SkipCodex -and $RequireCodex) { throw 'Parameters -SkipCodex and -RequireCodex are mutually exclusive.' }
if ($SkipCcSwitch -and $RequireCcSwitch) { throw 'Parameters -SkipCcSwitch and -RequireCcSwitch are mutually exclusive.' }

# Windows PowerShell 5.1 can inherit PowerShell 7's PSModulePath from CI/agent shells,
# which breaks autoloading of its own built-in modules (e.g. Get-FileHash).
$psHomeModules = $PSHOME + '\Modules'
if ($env:PSModulePath -notlike ($psHomeModules + '*')) {
    if ($env:PSModulePath) { $env:PSModulePath = $psHomeModules + ';' + $env:PSModulePath }
    else { $env:PSModulePath = $psHomeModules }
}
Import-Module -Name ($psHomeModules + '\Microsoft.PowerShell.Utility') -Force -ErrorAction SilentlyContinue

function Say([string]$m) { Write-Host "[ffr] $m" }

function Confirm-SkipMissing([string]$What, [string]$Detail) {
    # Only -PromptMissing asks; Enter, EOF or anything starting with Y skips (default Y).
    if (-not $PromptMissing) { return $true }
    Write-Host -NoNewline "$What not found ($Detail). Skip? [Y/n] "
    $ans = Read-Host
    if ($null -eq $ans) { return $true }
    $a = $ans.Trim()
    return ($a -eq '' -or $a -match '^[Yy]')
}

function Find-Cosign {
    # Mirrors ffr's own lookup (FFR_COSIGN env or a PATH entry named cosign /
    # cosign.exe), plus the winget portable layout (cosign-windows-amd64.exe in
    # its Links or Packages folder) and our download fallback dir, which may not
    # be on this process's PATH yet.
    if ($env:FFR_COSIGN) {
        $p = $env:FFR_COSIGN.Trim().Trim('"')
        if ($p -and (Test-Path -LiteralPath $p -PathType Leaf)) { return $p }
    }
    foreach ($name in @('cosign', 'cosign-windows-amd64')) {
        $c = Get-Command $name -ErrorAction SilentlyContinue | Where-Object { $_.CommandType -eq 'Application' } | Select-Object -First 1
        if ($c) { return $c.Source }
    }
    foreach ($p in @(
            (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links\cosign.exe'),
            (Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Links\cosign-windows-amd64.exe'),
            (Join-Path $env:LOCALAPPDATA 'Programs\cosign\cosign.exe'))) {
        if (Test-Path -LiteralPath $p -PathType Leaf) { return $p }
    }
    $pkgs = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages'
    if (Test-Path -LiteralPath $pkgs -PathType Container) {
        $hit = Get-ChildItem -LiteralPath $pkgs -Directory -Filter 'Sigstore.Cosign*' -ErrorAction SilentlyContinue |
            ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -File -Filter 'cosign*.exe' -ErrorAction SilentlyContinue } |
            Select-Object -First 1
        if ($hit) { return $hit.FullName }
    }
    return $null
}

function Add-UserPathDir([string]$Dir) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $cur) { $cur = '' }
    $normDir = $Dir.Trim().Trim('"').TrimEnd('\')
    $entries = @()
    if ($cur) { $entries = @($cur -split ';' | Where-Object { $_ -ne '' }) }
    foreach ($e in $entries) {
        if ($e.Trim().Trim('"').TrimEnd('\') -ieq $normDir) { return $false }
    }
    $newPath = (@($entries) + $Dir) -join ';'
    if ($newPath.Length -gt 32767) { throw 'User PATH would exceed 32767 characters; cannot add cosign to PATH.' }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    return $true
}

function Set-CosignCanonical([string]$Found) {
    # ffr's updater looks for a file literally named cosign / cosign.exe on PATH
    # (or FFR_COSIGN). The winget package installs cosign-windows-amd64.exe, so
    # give it a canonical cosign.exe hard link (copy fallback) in a PATH folder.
    if ((Split-Path -Leaf $Found) -ine 'cosign-windows-amd64.exe') { return $Found }
    $dir = Join-Path $env:LOCALAPPDATA 'Programs\cosign'
    $dst = Join-Path $dir 'cosign.exe'
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    if (Test-Path -LiteralPath $dst) { Remove-Item -LiteralPath $dst -Force }
    try {
        New-Item -ItemType HardLink -Path $dst -Target $Found -ErrorAction Stop | Out-Null
    } catch {
        Copy-Item -LiteralPath $Found -Destination $dst -Force
    }
    $added = Add-UserPathDir $dir
    if ($added) { Say "cosign linked as $dst (added to user PATH; new terminals only)" }
    else { Say "cosign linked as $dst" }
    return $dst
}

function Install-Cosign {
    # 1) winget package Sigstore.Cosign (hash-verified by winget's own manifest).
    $wg = Get-Command winget -ErrorAction SilentlyContinue | Where-Object { $_.CommandType -eq 'Application' } | Select-Object -First 1
    if ($wg) {
        Say 'installing cosign via winget (Sigstore.Cosign) ...'
        $wgArgs = @('install', '--id', 'Sigstore.Cosign', '-e', '--accept-source-agreements', '--accept-package-agreements', '--disable-interactivity')
        if ($env:HTTPS_PROXY) { $wgArgs += @('--proxy', $env:HTTPS_PROXY) }
        & $wg.Source @wgArgs
        if ($LASTEXITCODE -ne 0) { Say "winget exited with code $LASTEXITCODE" }
        if (Find-Cosign) { return }
        Say 'winget did not provide cosign; falling back to the GitHub release download ...'
    }
    # 2) Fallback: official release binary + SHA-256 from cosign_checksums.txt.
    $base = 'https://github.com/sigstore/cosign/releases/latest/download'
    $tmp = Join-Path $env:TEMP ('ffr-cosign-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    try {
        $dl = Join-Path $tmp 'cosign-windows-amd64.exe'
        $sums = Join-Path $tmp 'cosign_checksums.txt'
        Say "downloading $base/cosign-windows-amd64.exe (about 190 MB) ..."
        $iwr = @{ UseBasicParsing = $true; TimeoutSec = 600 }
        if ($env:HTTPS_PROXY) { $iwr.Proxy = $env:HTTPS_PROXY }
        Invoke-WebRequest -Uri "$base/cosign-windows-amd64.exe" -OutFile $dl @iwr
        $iwr.TimeoutSec = 60
        Invoke-WebRequest -Uri "$base/cosign_checksums.txt" -OutFile $sums @iwr
        $want = $null
        foreach ($line in (Get-Content -LiteralPath $sums)) {
            $parts = $line.Trim() -split '\s+'
            if ($parts.Count -ge 2 -and $parts[1] -ieq 'cosign-windows-amd64.exe') { $want = $parts[0].ToLower(); break }
        }
        if (-not $want) { throw 'cosign_checksums.txt has no entry for cosign-windows-amd64.exe' }
        $got = (Get-FileHash -Algorithm SHA256 -LiteralPath $dl).Hash.ToLower()
        if ($got -ne $want) { throw "cosign checksum mismatch (expected $want, got $got)" }
        $dir = Join-Path $env:LOCALAPPDATA 'Programs\cosign'
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $dst = Join-Path $dir 'cosign.exe'
        Copy-Item -LiteralPath $dl -Destination $dst -Force
        $added = Add-UserPathDir $dir
        if ($added) { Say "cosign installed: $dst (added to user PATH; new terminals only)" }
        else { Say "cosign installed: $dst" }
    } finally {
        Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

function Get-FfrVersion([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "ffr.exe not found: $Path"
    }
    $out = & $Path --version 2>$null
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        throw "not a working ffr executable (--version exit code $code): $Path"
    }
    $text = (@($out) -join "`n").Trim()
    if ($text -notmatch '^ff\s+\S+') {
        throw "unexpected --version output from $Path`: '$text'"
    }
    return $text
}

function Backup-FileUnique([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return }
    $base = $Path + '.bak-' + (Get-Date -Format 'yyyyMMdd-HHmmss')
    $candidate = $base
    $i = 1
    while (Test-Path -LiteralPath $candidate) {
        $candidate = $base + '-' + $i
        $i += 1
    }
    Copy-Item -LiteralPath $Path -Destination $candidate -Force
}

$script:InstallerPython = $null
$script:InstallerPythonArgs = @()
function Get-InstallerPython {
    if ($script:InstallerPython) { return $script:InstallerPython }
    $cands = @(
        @('python'),
        @('python3'),
        @('py', '-3')
    )
    $probe = 'import sys, sqlite3, tomllib; raise SystemExit(0 if sys.version_info >= (3, 11) else 1)'
    foreach ($cand in $cands) {
        $exeName = $cand[0]
        $cmd = Get-Command $exeName -ErrorAction SilentlyContinue | Where-Object { $_.CommandType -eq 'Application' } | Select-Object -First 1
        if (-not $cmd) { continue }
        $prefix = @()
        if ($cand.Count -gt 1) { $prefix = @($cand[1..($cand.Count - 1)]) }
        $probeArgs = @()
        $probeArgs += $prefix
        $probeArgs += @('-c', $probe)
        & $cmd.Source @probeArgs 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) {
            $script:InstallerPython = $cmd.Source
            $script:InstallerPythonArgs = $prefix
            return $cmd.Source
        }
    }
    throw 'No working Python 3.11+ (sqlite3 + tomllib) found; it is required to update an existing Codex config or CC Switch database. Install Python 3.11+, or pass -SkipCodex / -SkipCcSwitch to skip those steps.'
}

$script:HelperExitCode = 1
function Invoke-InstallerPythonHelper([string[]]$HelperArgs) {
    $py = Get-InstallerPython
    $all = @()
    if ($script:InstallerPythonArgs.Count -gt 0) { $all += $script:InstallerPythonArgs }
    $all += $HelperArgs
    & $py @all
    $script:HelperExitCode = $LASTEXITCODE
}

# ---- 1. find / build / verify ffr.exe ----------------------------------------
$repo = $PSScriptRoot
if (-not $Exe) {
    if ($NoBuild) {
        $cand = Join-Path $InstallDir 'ffr.exe'
        if (Test-Path -LiteralPath $cand) {
            $Exe = $cand
            Say "using installed: $cand"
        } else {
            throw "No -Exe given and no installed ffr.exe at $cand (with -NoBuild)."
        }
    } else {
        $target = Join-Path $repo 'target\x86_64-pc-windows-msvc\release\ffr.exe'
        if (-not (Test-Path -LiteralPath $target)) {
            Say 'building: cargo build --locked --release --target x86_64-pc-windows-msvc ...'
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
                throw 'cargo not found. Install Rust (https://rustup.rs) + VS Build Tools, or pass -Exe <path-to-ffr.exe>.'
            }
            Push-Location $repo
            try {
                & cargo build --locked --release --target x86_64-pc-windows-msvc
                if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
            } finally { Pop-Location }
        }
        $Exe = $target
    }
}
if (-not (Test-Path -LiteralPath $Exe)) { throw "ffr.exe not found: $Exe" }
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$srcVersion = Get-FfrVersion $Exe

# ---- 2. install ---------------------------------------------------------------
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$dest = Join-Path $InstallDir 'ffr.exe'
if ($Exe -ne $dest) {
    try { Copy-Item -LiteralPath $Exe -Destination $dest -Force }
    catch { throw "Cannot write $dest ($($_.Exception.Message)). Close Claude Desktop / Codex if they are using it, then re-run." }
    $h1 = (Get-FileHash -Algorithm SHA256 -LiteralPath $Exe).Hash
    $h2 = (Get-FileHash -Algorithm SHA256 -LiteralPath $dest).Hash
    if ($h1 -ne $h2) { throw "installed copy checksum mismatch: $dest" }
}
$destVersion = Get-FfrVersion $dest
Say "installed: $dest ($destVersion)"

if (-not $SkipPath) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $cur) { $cur = '' }
    $normDir = $InstallDir.Trim().Trim('"').TrimEnd('\')
    $entries = @()
    if ($cur) { $entries = @($cur -split ';' | Where-Object { $_ -ne '' }) }
    $present = $false
    foreach ($e in $entries) {
        $n = $e.Trim().Trim('"').TrimEnd('\')
        if ($n -ieq $normDir) { $present = $true; break }
    }
    if (-not $present) {
        $newPath = (@($entries) + $InstallDir) -join ';'
        if ($newPath.Length -gt 32767) {
            throw 'User PATH would exceed 32767 characters; shorten it or pass -SkipPath.'
        }
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
        Say "added to user PATH: $InstallDir (new terminals only)"
    }
}

$utf8 = New-Object System.Text.UTF8Encoding($false)

# ---- 3. Claude Desktop config -------------------------------------------------
if (-not $SkipClaude) {
    $cc = $ClaudeConfig
    if ($cc) {
        if (-not (Test-Path -LiteralPath $cc -PathType Leaf)) {
            throw "Claude config not found: $cc (explicit -ClaudeConfig must point to an existing file)"
        }
    } else {
        $roamingDir = Join-Path $env:APPDATA 'Claude'
        $localDir = Join-Path $env:LOCALAPPDATA 'Claude'
        $cands = @(
            (Join-Path $roamingDir 'claude_desktop_config.json'),
            (Join-Path $localDir 'claude_desktop_config.json')
        )
        $cc = $cands | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
        if (-not $cc) {
            if (Test-Path -LiteralPath $roamingDir -PathType Container) { $cc = $cands[0] }
            elseif (Test-Path -LiteralPath $localDir -PathType Container) { $cc = $cands[1] }
        }
        if (-not $cc) {
            $why = "Claude Desktop not found (no $roamingDir or $localDir)"
            if ($RequireClaude) { throw "$why; -RequireClaude makes registration mandatory (pass -SkipClaude to skip explicitly)." }
            if (-not (Confirm-SkipMissing 'Claude Desktop' "$roamingDir / $localDir")) { throw $why }
            Say "Claude Desktop not found - skipped ($roamingDir or $localDir missing; pass -RequireClaude to make this an error)"
        }
    }
}
if (-not $SkipClaude -and $cc) {
    $cfg = $null
    if (Test-Path -LiteralPath $cc) {
        Backup-FileUnique $cc
        $raw = Get-Content -LiteralPath $cc -Raw -Encoding UTF8
        if ($raw -and $raw.Trim()) {
            try { $parsed = $raw | ConvertFrom-Json } catch { throw "Cannot parse $cc as JSON: $($_.Exception.Message)" }
            if ($null -eq $parsed -or -not ($parsed -is [System.Management.Automation.PSCustomObject])) {
                throw "Claude config top-level JSON must be an object: $cc"
            }
            $cfg = $parsed
        }
    }
    if ($null -eq $cfg) { $cfg = [pscustomobject]@{} }
    $hasServers = $cfg.PSObject.Properties.Name -contains 'mcpServers'
    if ($hasServers) {
        $ms = $cfg.mcpServers
        if ($null -eq $ms -or -not ($ms -is [System.Management.Automation.PSCustomObject])) {
            throw "Claude config mcpServers must be a JSON object: $cc"
        }
    } else {
        $cfg | Add-Member -NotePropertyName mcpServers -NotePropertyValue ([pscustomobject]@{})
    }
    $entry = [pscustomobject]@{ command = $dest; args = @('mcp') }
    if ($cfg.mcpServers.PSObject.Properties.Name -contains 'ff') {
        $cfg.mcpServers.ff = $entry
    } else {
        $cfg.mcpServers | Add-Member -NotePropertyName ff -NotePropertyValue $entry
    }
    $parent = Split-Path -Parent $cc
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    [IO.File]::WriteAllText($cc, ($cfg | ConvertTo-Json -Depth 32), $utf8)
    try {
        $back = (Get-Content -LiteralPath $cc -Raw -Encoding UTF8) | ConvertFrom-Json
    } catch {
        throw "Claude config verification failed (invalid JSON after write): $cc"
    }
    if ($null -eq $back -or -not ($back.mcpServers -is [System.Management.Automation.PSCustomObject])) {
        throw "Claude config verification failed (mcpServers missing): $cc"
    }
    if ($back.mcpServers.ff.command -ne $dest -or (@($back.mcpServers.ff.args) -join ',') -ne 'mcp') {
        throw "Claude config verification failed: $cc"
    }
    Say "Claude Desktop config updated and verified: $cc  (restart Claude Desktop to load)"
}

# ---- 4. Codex config ----------------------------------------------------------
if (-not $SkipCodex) {
    $cx = $CodexConfig
    $explicitCodex = [bool]$CodexConfig
    if (-not $cx) { $cx = Join-Path $env:USERPROFILE '.codex\config.toml' }
    $cxDir = Split-Path -Parent $cx
    $cxFound = (Test-Path -LiteralPath $cx -PathType Leaf) -or (Test-Path -LiteralPath $cxDir -PathType Container)
    if (-not $cxFound) {
        if ($explicitCodex) { throw "Codex config not found: $cx (explicit -CodexConfig must point to an existing file or an existing directory)" }
        $why = "Codex not found (no $cxDir)"
        if ($RequireCodex) { throw "$why; -RequireCodex makes registration mandatory (pass -SkipCodex to skip explicitly)." }
        if (-not (Confirm-SkipMissing 'Codex' $cxDir)) { throw $why }
        Say "Codex not found - skipped (no $cxDir; pass -RequireCodex to make this an error); see README for the TOML snippet."
    } else {
        $helper = Join-Path $repo 'install_helper.py'
        if (-not (Test-Path -LiteralPath $helper)) { throw "Installer helper not found: $helper" }
        if (Test-Path -LiteralPath $cx -PathType Leaf) { Backup-FileUnique $cx }
        $hargs = @($helper, 'codex', $cx, $dest)
        $helperOut = @(Invoke-InstallerPythonHelper -HelperArgs $hargs)
        if ($script:HelperExitCode -ne 0) { throw "Codex config update failed for $cx" }
        Say "Codex config $(($helperOut -join '')) and verified: $cx  (restart Codex to load)"
    }
}

# ---- 5. CC Switch registration ------------------------------------------------
# Upserts the ff row in CC Switch's mcp_servers table (enabled_codex = 1),
# preserving existing flags and other rows, and verifies read-back. A database
# that exists but cannot be updated (no enabled_codex column, locked, bad
# read-back) is always an error. A missing database is skipped with a notice
# unless it was passed explicitly with -CcSwitchDb or -RequireCcSwitch is set.
if (-not $SkipCcSwitch) {
    $explicitDb = [bool]$CcSwitchDb
    $db = $CcSwitchDb
    if (-not $db) { $db = Join-Path $env:USERPROFILE '.cc-switch\cc-switch.db' }
    if (-not (Test-Path -LiteralPath $db -PathType Leaf)) {
        $why = "CC Switch database not found: $db"
        if ($explicitDb) { throw "$why (explicit -CcSwitchDb must point to an existing file)" }
        if ($RequireCcSwitch) { throw "$why; -RequireCcSwitch makes registration mandatory (pass -SkipCcSwitch to skip explicitly)." }
        if (-not (Confirm-SkipMissing 'CC Switch' $db)) { throw $why }
        Say "CC Switch not found - skipped ($db; pass -RequireCcSwitch to make this an error)"
    } else {
        $helper = Join-Path $repo 'install_helper.py'
        if (-not (Test-Path -LiteralPath $helper)) { throw "Installer helper not found: $helper" }
        $cargs = @($helper, 'ccswitch', $db, $dest)
        $null = @(Invoke-InstallerPythonHelper -HelperArgs $cargs)
        if ($script:HelperExitCode -ne 0) { throw "CC Switch registration failed for $db" }
        Say "CC Switch updated and verified: $db  (ff -> $dest; enabled_codex = 1)"
    }
}

# ---- 6. Sigstore cosign (optional) --------------------------------------------
# `ffr update` verifies the release's Sigstore bundle (cosign verify-blob) when a
# cosign binary is found (FFR_COSIGN or PATH); without it SHA-256 is still
# verified and the result records `skipped`. -InstallCosign installs cosign:
# winget package Sigstore.Cosign first, then the GitHub release binary checked
# against cosign_checksums.txt, placed in %LOCALAPPDATA%\Programs\cosign (PATH).
if ($InstallCosign) {
    $cosign = Find-Cosign
    if ($cosign) {
        $canon = Set-CosignCanonical $cosign
        if ($canon -ne $cosign) { Say "cosign already present: $cosign (canonical name: $canon)" }
        else { Say "cosign already present: $cosign" }
    } else {
        Install-Cosign
        $cosign = Find-Cosign
        if (-not $cosign) { throw 'cosign installation did not produce a cosign binary (winget and the GitHub release download both failed)' }
        $canon = Set-CosignCanonical $cosign
        Say "cosign ready: $canon - 'ffr update' will verify the Sigstore release signature"
    }
} else {
    $cosign = Find-Cosign
    if ($cosign) {
        Say "cosign found: $cosign - 'ffr update' will verify the Sigstore release signature"
    } else {
        Say "Sigstore: cosign not found - 'ffr update' will verify SHA-256 only; rerun with -InstallCosign (or: winget install --id Sigstore.Cosign -e) to verify release signatures"
    }
}

Say 'done. Restart Claude Desktop / Codex / CC Switch to load the ff MCP server.'
Say 'CLI: open a new terminal and run: ffr --version'
