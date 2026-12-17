<#
.SYNOPSIS
    Removes GlassBox for the current user on Windows.

.DESCRIPTION
    Runs `glassbox uninstall`, which removes everything GlassBox added to the agents'
    configuration: its entries in Claude Desktop and Claude Code (hooks, MCP server, the
    /glassbox skill), unwrapping every wrapped MCP server; its Codex hooks and $glassbox skill;
    its DeepSeek Harness files and Codewhale hook entries when it connected them; and the app's
    notification registration. Backups of the edited files are kept. It then closes the app,
    deletes the binaries from %LOCALAPPDATA%\Programs\GlassBox\bin and removes that directory from
    the user PATH.

.PARAMETER KeepConfig
    Do not run `glassbox uninstall` (leave the agents' configuration as it is). The app's
    notification registration is still removed.

.PARAMETER RemoveData
    Also delete GlassBox's data directory (%LOCALAPPDATA%\GlassBox: preview sandbox, settings).

.PARAMETER InstallDir
    Where the binaries were installed. Default: %LOCALAPPDATA%\Programs\GlassBox\bin.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\uninstall.ps1 -RemoveData
#>
[CmdletBinding()]
param(
    [switch]$KeepConfig,
    [switch]$RemoveData,
    [string]$InstallDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Names = @('glassbox', 'glassbox-app', 'glassbox-mcp', 'glassbox-proxy', 'glassbox-hook')

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

# --- User PATH helpers ---------------------------------------------------------------------------
# HKCU\Environment\Path is read and written raw. [Environment]::GetEnvironmentVariable('Path','User')
# expands REG_EXPAND_SZ references such as %USERPROFILE% and SetEnvironmentVariable(...,'User')
# writes REG_SZ back, which would freeze every other entry to its current expansion. Here only the
# GlassBox directory is added or removed; every other entry and the value kind are kept as they are.
function Open-UserEnvironmentKey([bool]$Writable) {
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $Writable)
    if ($null -eq $key -and $Writable) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    }
    return $key
}

function Get-UserPathRaw($Key) {
    if ($null -eq $Key -or -not ($Key.GetValueNames() -contains 'Path')) { return '' }
    $value = $Key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
    if ($null -eq $value) { return '' }
    return [string]$value
}

function Get-UserPathKind($Key) {
    if ($null -ne $Key -and ($Key.GetValueNames() -contains 'Path')) {
        $kind = $Key.GetValueKind('Path')
        if ($kind -eq [Microsoft.Win32.RegistryValueKind]::String -or
            $kind -eq [Microsoft.Win32.RegistryValueKind]::ExpandString) {
            return $kind
        }
    }
    # Windows' own default for the user PATH.
    return [Microsoft.Win32.RegistryValueKind]::ExpandString
}

function Test-SamePathEntry([string]$Entry, [string]$Dir) {
    if (-not $Entry -or -not $Entry.Trim()) { return $false }
    $expanded = [Environment]::ExpandEnvironmentVariables($Entry.Trim().Trim('"'))
    return $expanded.TrimEnd('\') -ieq $Dir.TrimEnd('\')
}

function Send-EnvironmentChanged {
    # Tell Explorer (and so newly started terminals) that the environment changed.
    try {
        if (-not ('GlassBoxInstall.NativeMethods' -as [type])) {
            Add-Type -Namespace GlassBoxInstall -Name NativeMethods -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
        }
        $result = [UIntPtr]::Zero
        # HWND_BROADCAST, WM_SETTINGCHANGE, SMTO_ABORTIFHUNG, 5 s.
        [void][GlassBoxInstall.NativeMethods]::SendMessageTimeout(
            [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment', 0x0002, 5000, [ref]$result)
    }
    catch {
        # Add-Type unavailable (e.g. constrained language mode): setting and clearing a throwaway
        # user variable makes .NET broadcast the same message.
        try {
            [Environment]::SetEnvironmentVariable('GLASSBOX_PATH_REFRESH', '1', 'User')
            [Environment]::SetEnvironmentVariable('GLASSBOX_PATH_REFRESH', $null, 'User')
        }
        catch {
            Write-Warning 'Could not announce the PATH change; sign out and back in if new terminals do not see it.'
        }
    }
}

if (-not $env:LOCALAPPDATA) {
    throw 'LOCALAPPDATA is not set; cannot determine the install location.'
}
if (-not $InstallDir) {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\GlassBox\bin'
}
$Glassbox = Join-Path $InstallDir 'glassbox.exe'

# --- 1. Remove GlassBox from the Claude configuration --------------------------------------------
if (-not $KeepConfig) {
    if (Test-Path -LiteralPath $Glassbox -PathType Leaf) {
        Write-Step 'Removing GlassBox from the agents (glassbox uninstall)'
        & $Glassbox uninstall
        if ($LASTEXITCODE -ne 0) {
            Write-Warning "glassbox uninstall reported a problem (exit code $LASTEXITCODE); continuing with file removal."
        }
    }
    else {
        Write-Warning "$Glassbox not found; skipping the Claude configuration cleanup."
    }
}

# The app's notification registration (HKCU only, GlassBox's own key), which `glassbox uninstall`
# takes back above; with -KeepConfig it is removed here, when the app's marker says it made one.
$NotifyMarker = Join-Path $env:LOCALAPPDATA 'GlassBox\GlassBox\data\notifications-registered'
if ($KeepConfig -and (Test-Path -LiteralPath $NotifyMarker -PathType Leaf)) {
    $Aumid = 'HKCU:\Software\Classes\AppUserModelId\GlassBox.App'
    if (Test-Path -LiteralPath $Aumid) {
        Write-Step 'Removing the notification registration'
        Remove-Item -LiteralPath $Aumid -Recurse -Force -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $NotifyMarker -Force -ErrorAction SilentlyContinue
}

# --- 2. Close running GlassBox processes from the install dir ------------------------------------
foreach ($n in $Names) {
    $exe = Join-Path $InstallDir "$n.exe"
    Get-Process -Name $n -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -eq $exe } catch { $false }
    } | ForEach-Object {
        Write-Host "    stopping $n (pid $($_.Id))"
        Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
        $_.WaitForExit(3000) | Out-Null
    }
}

# --- 3. Delete the binaries ----------------------------------------------------------------------
if (Test-Path -LiteralPath $InstallDir) {
    Write-Step "Deleting $InstallDir"
    $Leftover = $false
    foreach ($n in $Names) {
        $exe = Join-Path $InstallDir "$n.exe"
        if (Test-Path -LiteralPath $exe) {
            try { Remove-Item -LiteralPath $exe -Force }
            catch {
                Write-Warning "$n.exe is in use (is Claude Desktop still running?); delete it later: $exe"
                $Leftover = $true
            }
        }
    }
    Get-ChildItem -LiteralPath $InstallDir -Filter '*.old-*' -ErrorAction SilentlyContinue |
        ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
    if (-not $Leftover -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
        Remove-Item -LiteralPath $InstallDir -Force
        $Parent = Split-Path -Parent $InstallDir
        if ((Split-Path -Leaf $Parent) -eq 'GlassBox' -and -not (Get-ChildItem -LiteralPath $Parent -Force)) {
            Remove-Item -LiteralPath $Parent -Force
        }
    }
}

# --- 4. PATH -------------------------------------------------------------------------------------
$EnvKey = Open-UserEnvironmentKey $true
try {
    $UserPath = Get-UserPathRaw $EnvKey
    if ($UserPath) {
        $All = @($UserPath -split ';')
        # Only touch PATH if our directory is actually on it; every other entry is kept verbatim
        # (unexpanded) and the value keeps its registry kind.
        if (@($All | Where-Object { Test-SamePathEntry $_ $InstallDir }).Count -gt 0) {
            Write-Step 'Removing the install directory from the user PATH'
            $Kind = Get-UserPathKind $EnvKey
            $NewPath = @($All | Where-Object { -not (Test-SamePathEntry $_ $InstallDir) }) -join ';'
            $EnvKey.SetValue('Path', $NewPath, $Kind)
            Send-EnvironmentChanged
        }
    }
}
finally {
    if ($null -ne $EnvKey) { $EnvKey.Close() }
}

# --- 5. Data -------------------------------------------------------------------------------------
$DataDir = Join-Path $env:LOCALAPPDATA 'GlassBox'
if ($RemoveData) {
    if (Test-Path -LiteralPath $DataDir) {
        Write-Step "Deleting GlassBox data ($DataDir)"
        Remove-Item -LiteralPath $DataDir -Recurse -Force
    }
}
elseif (Test-Path -LiteralPath $DataDir) {
    Write-Host "GlassBox data was kept in $DataDir (re-run with -RemoveData to delete it)."
}

Write-Host ''
Write-Host 'GlassBox was removed. Restart Claude Desktop to finish.' -ForegroundColor Green
