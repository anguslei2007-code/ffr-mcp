#requires -version 5.1
<#
.SYNOPSIS
    ffr one-click deploy (Windows 10/11 x64).

.DESCRIPTION
    1. Locates (or builds with cargo) ffr.exe
    2. Installs it to %LOCALAPPDATA%\Programs\ffr\ffr.exe and adds that folder to the user PATH
    3. Registers the "ff" MCP server in Claude Desktop's claude_desktop_config.json
       and/or Codex's ~\.codex\config.toml (existing files are backed up first;
       other MCP servers are left untouched)

    Restart Claude Desktop / Codex afterwards to load the server.

.PARAMETER Exe
    Use this ffr.exe instead of building / using the installed copy.

.PARAMETER NoBuild
    Never run cargo; fail if -Exe is not given and no installed copy exists.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File install.ps1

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
    [switch]$SkipPath
)

$ErrorActionPreference = 'Stop'
function Say([string]$m) { Write-Host "[ffr] $m" }

# ---- 1. find / build ffr.exe -------------------------------------------------
$repo = $PSScriptRoot
if (-not $Exe) {
    if ($NoBuild) {
        $cand = Join-Path $InstallDir 'ffr.exe'
        if (Test-Path -LiteralPath $cand) { $Exe = $cand; Say "using installed: $cand" }
        else { throw "No -Exe given and no installed ffr.exe at $cand (with -NoBuild)." }
    } else {
        $target = Join-Path $repo 'target\x86_64-pc-windows-msvc\release\ffr.exe'
        if (-not (Test-Path -LiteralPath $target)) {
            Say 'building: cargo build --release --target x86_64-pc-windows-msvc ...'
            if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
                throw 'cargo not found. Install Rust (https://rustup.rs) + VS Build Tools, or pass -Exe <path-to-ffr.exe>.'
            }
            Push-Location $repo
            try {
                & cargo build --release --target x86_64-pc-windows-msvc
                if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
            } finally { Pop-Location }
        }
        $Exe = $target
    }
}
if (-not (Test-Path -LiteralPath $Exe)) { throw "ffr.exe not found: $Exe" }
$Exe = (Resolve-Path -LiteralPath $Exe).Path

# ---- 2. install ---------------------------------------------------------------
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$dest = Join-Path $InstallDir 'ffr.exe'
if ($Exe -ne $dest) {
    try { Copy-Item -LiteralPath $Exe -Destination $dest -Force }
    catch { throw "Cannot write $dest ($($_.Exception.Message)). Close Claude Desktop / Codex if they are using it, then re-run." }
}
Say "installed: $dest"
Say (& $dest --version)

if (-not $SkipPath) {
    $cur = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($null -eq $cur) { $cur = '' }
    if (($cur -split ';') -notcontains $InstallDir) {
        [Environment]::SetEnvironmentVariable('Path', ($cur.TrimEnd(';') + ';' + $InstallDir).TrimStart(';'), 'User')
        Say "added to user PATH: $InstallDir (new terminals only)"
    }
}

$utf8 = New-Object System.Text.UTF8Encoding($false)

# ---- 3. Claude Desktop config -------------------------------------------------
if (-not $SkipClaude) {
    $cc = $ClaudeConfig
    if (-not $cc) {
        $cands = @(
            (Join-Path $env:APPDATA 'Claude\claude_desktop_config.json'),
            (Join-Path $env:LOCALAPPDATA 'Claude\claude_desktop_config.json')
        )
        $cc = $cands | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
        if (-not $cc) { $cc = $cands[0] }  # create the standard location
    }
    $cfg = $null
    if (Test-Path -LiteralPath $cc) {
        Copy-Item -LiteralPath $cc -Destination ($cc + '.bak-' + (Get-Date -Format 'yyyyMMdd-HHmmss')) -Force
        $raw = Get-Content -LiteralPath $cc -Raw -Encoding UTF8
        if ($raw -and $raw.Trim()) {
            try { $cfg = $raw | ConvertFrom-Json } catch { throw "Cannot parse $cc as JSON: $($_.Exception.Message)" }
        }
    }
    if ($null -eq $cfg) { $cfg = New-Object psobject }
    if (-not ($cfg.PSObject.Properties.Name -contains 'mcpServers')) {
        $cfg | Add-Member -NotePropertyName mcpServers -NotePropertyValue (New-Object psobject)
    }
    $entry = [pscustomobject]@{ command = $dest; args = @('mcp') }
    if ($cfg.mcpServers.PSObject.Properties.Name -contains 'ff') {
        $cfg.mcpServers.ff = $entry
    } else {
        $cfg.mcpServers | Add-Member -NotePropertyName ff -NotePropertyValue $entry
    }
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $cc) | Out-Null
    [IO.File]::WriteAllText($cc, ($cfg | ConvertTo-Json -Depth 32), $utf8)
    Say "Claude Desktop config updated: $cc  (restart Claude Desktop to load)"
}

# ---- 4. Codex config ----------------------------------------------------------
if (-not $SkipCodex) {
    $cx = $CodexConfig
    if (-not $cx) { $cx = Join-Path $env:USERPROFILE '.codex\config.toml' }
    $cxDir = Split-Path -Parent $cx
    if ((Test-Path -LiteralPath $cx) -or (Test-Path -LiteralPath $cxDir)) {
        $exeToml = $dest -replace '\\', '/'
        $txt = $null
        if (Test-Path -LiteralPath $cx) {
            Copy-Item -LiteralPath $cx -Destination ($cx + '.bak-' + (Get-Date -Format 'yyyyMMdd-HHmmss')) -Force
            $txt = Get-Content -LiteralPath $cx -Raw -Encoding UTF8
            if ($txt -and ($txt -match '(?m)^\s*\[mcp_servers\.ff\]')) {
                Say "Codex config already has [mcp_servers.ff] - left untouched: $cx"
                $txt = $null
            }
        }
        if ($null -ne $txt) {
            $block = "[mcp_servers.ff]`ncommand = `"$exeToml`"`nargs = [`"mcp`"]`n"
            $new = (($txt.TrimEnd() + "`n`n" + $block).TrimStart())
            New-Item -ItemType Directory -Force -Path $cxDir | Out-Null
            [IO.File]::WriteAllText($cx, $new, $utf8)
            Say "Codex config updated: $cx  (restart Codex to load)"
        }
    } else {
        Say "Codex not found (no $cxDir) - skipped; see README for the TOML snippet."
    }
}

Say 'done. Restart Claude Desktop / Codex to load the ff MCP server.'
Say 'CLI: open a new terminal and run: ffr --version'
