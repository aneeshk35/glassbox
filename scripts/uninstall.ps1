<#
.SYNOPSIS
    Removes GlassBox for the current user on Windows.

.DESCRIPTION
    Runs `glassbox uninstall`, which removes everything GlassBox added to the agents'
    configuration: its entries in Claude Desktop and Claude Code (hooks, MCP server, the
    /glassbox skill), unwrapping every wrapped MCP server; its Codex hooks and $glassbox skill;
    its DeepSeek Harness files and Codewhale hook entries when it connected them; and the app's
    notification registration. Backups of the edited files are kept. It then closes the app,
    deletes the binaries from %LOCALAPPDATA%\Programs\GlassBox\bin, removes that directory from
    the user PATH and removes the Start menu and sign-in (autostart) shortcuts.

    If the configuration cleanup fails, the binaries are kept (so no agent is left pointing at a
    missing file) and the script stops; fix the reported problem and run it again, or use -Force.

    Quit Claude Desktop first when you have wrapped MCP servers with `glassbox wrap`: their
    glassbox-proxy processes belong to Claude Desktop, and this script will not kill them.

.PARAMETER KeepConfig
    Do not run `glassbox uninstall` (leave the agents' configuration as it is). The app's
    notification registration is still removed.

.PARAMETER RemoveData
    Also delete GlassBox's data directory (%LOCALAPPDATA%\GlassBox: preview sandbox, settings).

.PARAMETER InstallDir
    Where the binaries were installed. Default: the folder this script is in when it is the copy
    the installer placed next to the binaries, otherwise %LOCALAPPDATA%\Programs\GlassBox\bin.

.PARAMETER Force
    Remove the files even if the configuration cleanup failed or could not run, and even while
    Claude Desktop is still running wrapped MCP servers through glassbox-proxy (those processes
    are left running; their file is deleted later or reported for you to delete).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\uninstall.ps1 -RemoveData
#>
[CmdletBinding()]
param(
    [switch]$KeepConfig,
    [switch]$RemoveData,
    [switch]$Force,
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
    # The installer keeps a copy of this script next to the binaries (the release zip has one next
    # to the binaries too, but also install.ps1, which the install folder never has).
    $Here = $PSScriptRoot
    if ($Here -and (Test-Path -LiteralPath (Join-Path $Here 'glassbox.exe') -PathType Leaf) -and
        -not (Test-Path -LiteralPath (Join-Path $Here 'install.ps1'))) {
        $InstallDir = $Here
    }
    else {
        $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\GlassBox\bin'
    }
}
$InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
if ($InstallDir.Length -gt 3) { $InstallDir = $InstallDir.TrimEnd('\') }
$Glassbox = Join-Path $InstallDir 'glassbox.exe'

function Get-InstalledProcess([string]$Name) {
    $exe = Join-Path $InstallDir "$Name.exe"
    Get-Process -Name $Name -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -ieq $exe } catch { $false }
    }
}

# --- 0. Wrapped MCP servers still running --------------------------------------------------------
# glassbox-proxy runs the user's own MCP servers for Claude Desktop (`glassbox wrap`). Killing it
# would take those servers down in the middle of a session, so stop here and ask the user to quit
# Claude Desktop first.
$Proxies = @(Get-InstalledProcess 'glassbox-proxy')
if ($Proxies.Count -gt 0 -and -not $Force) {
    Write-Host ''
    Write-Host ("Claude Desktop is running {0} MCP server(s) through glassbox-proxy (pid {1})." -f
        $Proxies.Count, (($Proxies | ForEach-Object { $_.Id }) -join ', ')) -ForegroundColor Yellow
    Write-Host 'Quit Claude Desktop completely (right-click the tray icon -> Quit), then run this again.'
    Write-Host 'Nothing was changed. (-Force continues anyway and leaves those processes running.)'
    exit 1
}

# --- 1. Remove GlassBox from the agents' configuration -------------------------------------------
$OtherBinaries = @($Names | Where-Object {
        $_ -ne 'glassbox' -and (Test-Path -LiteralPath (Join-Path $InstallDir "$_.exe") -PathType Leaf)
    })
if (-not $KeepConfig) {
    $Problem = $null
    if (Test-Path -LiteralPath $Glassbox -PathType Leaf) {
        Write-Step 'Removing GlassBox from the agents (glassbox uninstall)'
        try {
            & $Glassbox uninstall
            if ($LASTEXITCODE -ne 0) {
                $Problem = "glassbox uninstall reported a problem (exit code $LASTEXITCODE, details above)."
            }
        }
        catch {
            # E.g. blocked by Smart App Control or an antivirus.
            $Problem = "Could not run ${Glassbox}: $($_.Exception.Message)"
        }
    }
    elseif ($OtherBinaries.Count -gt 0) {
        $Problem = "$Glassbox is missing, so the agents' configuration could not be cleaned up."
    }
    else {
        Write-Warning "No GlassBox binaries in $InstallDir; skipping the agents' configuration cleanup (pass -InstallDir if you installed elsewhere)."
    }
    if ($Problem) {
        if (-not $Force) {
            Write-Host ''
            Write-Host $Problem -ForegroundColor Yellow
            Write-Host 'No files were deleted, so Claude Code, Codex and Claude Desktop are not left pointing at'
            Write-Host "missing files in $InstallDir."
            Write-Host 'Fix the problem above (every edited config has .glassbox-backup-<unix-ms> copies next to'
            Write-Host 'it; "glassbox doctor" shows what is still connected), then run this again.'
            Write-Host '-Force removes the files anyway.'
            exit 1
        }
        Write-Warning "$Problem Continuing because of -Force: the agents may still point at the deleted binaries."
    }
}
else {
    Write-Warning ("-KeepConfig: the agents' configs were left as they are and may still point at the " +
        "binaries in $InstallDir after they are deleted.")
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
# The app, GlassBox's own MCP server and hooks. glassbox-proxy is never stopped: it runs other MCP
# servers for Claude Desktop (with -Force it is left running and its file is handled below).
foreach ($n in @($Names | Where-Object { $_ -ne 'glassbox-proxy' })) {
    Get-InstalledProcess $n | ForEach-Object {
        Write-Host "    stopping $n (pid $($_.Id))"
        Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
        $_.WaitForExit(3000) | Out-Null
    }
}

# --- 3. Start menu and sign-in shortcuts ---------------------------------------------------------
function Test-OurShortcut([string]$LinkPath) {
    # Only a shortcut that starts this install's app (or one that cannot be read) is removed.
    try {
        $shell = New-Object -ComObject WScript.Shell
        try { $target = $shell.CreateShortcut($LinkPath).TargetPath }
        finally { [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
        return (-not $target) -or ($target -ieq (Join-Path $InstallDir 'glassbox-app.exe'))
    }
    catch { return $true }
}
foreach ($folder in 'Programs', 'Startup') {
    # Empty for an account without these shell folders (install.ps1 then made no shortcut there).
    $dir = [Environment]::GetFolderPath($folder)
    if (-not $dir) { continue }
    $link = Join-Path $dir 'GlassBox.lnk'
    if (Test-Path -LiteralPath $link -PathType Leaf) {
        if (Test-OurShortcut $link) {
            Write-Step "Removing $link"
            Remove-Item -LiteralPath $link -Force -ErrorAction SilentlyContinue
        }
        else {
            Write-Warning "Kept ${link}: it starts a GlassBox app outside $InstallDir."
        }
    }
}

# --- 4. Delete the binaries ----------------------------------------------------------------------
$Leftover = @()
if (Test-Path -LiteralPath $InstallDir) {
    Write-Step "Deleting $InstallDir"
    $Files = @($Names | ForEach-Object { Join-Path $InstallDir "$_.exe" }) + @(Join-Path $InstallDir 'uninstall.ps1')
    foreach ($f in $Files) {
        if (Test-Path -LiteralPath $f) {
            try { Remove-Item -LiteralPath $f -Force }
            catch {
                # Still running (a -Force run with Claude Desktop open, or a process this script
                # could not stop): a running executable cannot be deleted on Windows. It goes on
                # the list printed at the end.
                $Leftover += $f
            }
        }
    }
    foreach ($old in @(Get-ChildItem -LiteralPath $InstallDir -Filter '*.old-*' -ErrorAction SilentlyContinue)) {
        try { Remove-Item -LiteralPath $old.FullName -Force } catch { $Leftover += $old.FullName }
    }
    if ($Leftover.Count -eq 0 -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
        try {
            Remove-Item -LiteralPath $InstallDir -Force
            $Parent = Split-Path -Parent $InstallDir
            if ((Split-Path -Leaf $Parent) -eq 'GlassBox' -and -not (Get-ChildItem -LiteralPath $Parent -Force)) {
                Remove-Item -LiteralPath $Parent -Force
            }
        }
        catch {
            # Typically a terminal whose current folder is the install folder.
            Write-Warning "Could not remove the empty folder $InstallDir ($($_.Exception.Message)); delete it later."
        }
    }
}

# --- 5. PATH -------------------------------------------------------------------------------------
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

# --- 6. Data -------------------------------------------------------------------------------------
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
if ($Leftover.Count -gt 0) {
    Write-Host 'These files are still in use and were left in place:' -ForegroundColor Yellow
    $Leftover | ForEach-Object { Write-Host "    $_" }
    Write-Host "Quit Claude Desktop (tray icon -> Quit) and close Claude Code sessions, then delete $InstallDir."
    Write-Host ''
}
Write-Host 'GlassBox was removed. Restart Claude Desktop to finish.' -ForegroundColor Green
