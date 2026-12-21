<#
.SYNOPSIS
    Installs GlassBox for the current user on Windows (no administrator rights needed).

.DESCRIPTION
    Copies the five GlassBox binaries (glassbox, glassbox-app, glassbox-mcp, glassbox-proxy,
    glassbox-hook) and uninstall.ps1 to %LOCALAPPDATA%\Programs\GlassBox\bin, removes the
    downloaded-file mark (Mark of the Web) from the installed copies, adds a GlassBox Start menu
    shortcut, optionally adds the directory to the user PATH and starts GlassBox at sign-in, then
    runs `glassbox install` to connect Claude Desktop and Claude Code.

    Binaries are taken from, in order: a fresh `cargo build --release` (-FromSource), the
    directory of this script, or a "bin" directory next to this script or in the current
    directory.

    Every config file GlassBox edits is backed up next to itself first
    (<file>.glassbox-backup-<unix-ms>).

.PARAMETER FromSource
    Build the binaries with `cargo build --release` from the repository this script lives in.

.PARAMETER AddToPath
    Add the install directory to the user PATH (takes effect in new terminals).

.PARAMETER NoHooks
    Do not add the Claude Code hooks (passes --no-hooks).

.PARAMETER StreamText
    Also add the Claude Code MessageDisplay hook, which streams assistant text into the app as it
    is written (passes --stream-text). Claude Code waits for that hook on every batch of displayed
    lines, so it is off by default.

.PARAMETER DesktopOnly
    Only connect Claude Desktop (passes --desktop).

.PARAMETER CodeOnly
    Only connect Claude Code (passes --code).

.PARAMETER Codex
    Also connect Codex (passes --codex). Without it, Codex is only updated if GlassBox's Codex
    hooks are already installed.

.PARAMETER SkipConfigure
    Only copy the binaries; do not run `glassbox install`.

.PARAMETER InstallDir
    Where to put the binaries. Default: %LOCALAPPDATA%\Programs\GlassBox\bin. A relative path is
    resolved against the current directory.

.PARAMETER Autostart
    Also start the GlassBox app when you sign in to Windows (a shortcut in your Startup folder),
    so "needs you" alerts keep working after a reboot. Off by default.

.PARAMETER NoShortcut
    Do not create the GlassBox Start menu shortcut.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\install.ps1 -AddToPath

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1 -FromSource -AddToPath -CodeOnly
#>
[CmdletBinding()]
param(
    [switch]$FromSource,
    [switch]$AddToPath,
    [switch]$NoHooks,
    [switch]$StreamText,
    [switch]$DesktopOnly,
    [switch]$CodeOnly,
    [switch]$Codex,
    [switch]$SkipConfigure,
    [switch]$Autostart,
    [switch]$NoShortcut,
    [string]$InstallDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Names = @('glassbox', 'glassbox-app', 'glassbox-mcp', 'glassbox-proxy', 'glassbox-hook')

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Test-BinDir([string]$Dir) {
    if (-not $Dir -or -not (Test-Path -LiteralPath $Dir -PathType Container)) { return $false }
    foreach ($n in $Names) {
        if (-not (Test-Path -LiteralPath (Join-Path $Dir "$n.exe") -PathType Leaf)) { return $false }
    }
    return $true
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

if ($NoHooks -and $StreamText) {
    throw '-NoHooks and -StreamText are mutually exclusive.'
}
if ($DesktopOnly -and $CodeOnly) {
    throw '-DesktopOnly and -CodeOnly are mutually exclusive (omit both to connect both).'
}
if (-not $env:LOCALAPPDATA) {
    throw 'LOCALAPPDATA is not set; cannot determine the install location.'
}
if (-not $InstallDir) {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\GlassBox\bin'
}
# An absolute path: it is written into the user PATH, the shortcuts and (through --bin-dir) the
# agents' configs, where a relative one would resolve against whatever folder a terminal is in.
$InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
if ($InstallDir.Length -gt 3) { $InstallDir = $InstallDir.TrimEnd('\') }

# --- 1. Find or build the binaries ---------------------------------------------------------------
$SourceDir = $null
if ($FromSource) {
    $RepoRoot = Split-Path -Parent $PSScriptRoot
    if (-not (Test-Path -LiteralPath (Join-Path $RepoRoot 'Cargo.toml'))) {
        throw "-FromSource: no Cargo.toml in $RepoRoot (run this script from the GlassBox repository)."
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'cargo not found. Install Rust from https://rustup.rs and try again.'
    }
    Write-Step 'Building GlassBox (cargo build --release)'
    Push-Location $RepoRoot
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
    $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $RepoRoot 'target' }
    $SourceDir = Join-Path $TargetDir 'release'
}
else {
    $Candidates = @(
        $PSScriptRoot,
        (Join-Path $PSScriptRoot 'bin'),
        (Join-Path (Get-Location).Path 'bin')
    )
    foreach ($c in $Candidates) {
        if (Test-BinDir $c) { $SourceDir = $c; break }
    }
    if (-not $SourceDir) {
        throw ("Prebuilt GlassBox binaries not found next to this script or in .\bin. " +
            "Download the Windows release zip, or run with -FromSource to build them.")
    }
}
if (-not (Test-BinDir $SourceDir)) {
    throw "Not all GlassBox binaries were found in $SourceDir"
}

# --- 2. Copy them into place ---------------------------------------------------------------------
Write-Step "Installing binaries to $InstallDir"
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

# Leftovers from earlier updates (binaries that were in use at the time).
Get-ChildItem -LiteralPath $InstallDir -Filter '*.old-*' -ErrorAction SilentlyContinue |
    ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }

# Set when an earlier install's binaries are replaced: a running Claude Desktop keeps the old
# glassbox-mcp until it restarts, so `glassbox install` lists that step even for an unchanged config.
$Replaced = $false
$SameDir = (Resolve-Path -LiteralPath $SourceDir).Path.TrimEnd('\') -eq (Resolve-Path -LiteralPath $InstallDir).Path.TrimEnd('\')
if (-not $SameDir) {
    # Close a running GlassBox app started from the install dir so it can be replaced.
    $AppPath = Join-Path $InstallDir 'glassbox-app.exe'
    Get-Process -Name 'glassbox-app' -ErrorAction SilentlyContinue | Where-Object {
        try { $_.Path -eq $AppPath } catch { $false }
    } | ForEach-Object {
        Write-Host "    closing the running GlassBox app (pid $($_.Id)) to update it"
        Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue
        $_.WaitForExit(3000) | Out-Null
    }

    foreach ($n in $Names) {
        $src = Join-Path $SourceDir "$n.exe"
        $dst = Join-Path $InstallDir "$n.exe"
        if (Test-Path -LiteralPath $dst) {
            $Replaced = $true
            try {
                Remove-Item -LiteralPath $dst -Force
            }
            catch {
                # In use (e.g. glassbox-mcp started by Claude Desktop): a running executable can be
                # renamed but not deleted or overwritten on Windows.
                $old = "$dst.old-$([DateTime]::UtcNow.Ticks)"
                Move-Item -LiteralPath $dst -Destination $old -Force
                Write-Host "    $n.exe is in use; the new version applies after Claude restarts it"
            }
        }
        Copy-Item -LiteralPath $src -Destination $dst -Force
        Write-Host "    $n.exe"
    }
    # The uninstaller, kept next to the binaries so it is at hand later (it removes itself).
    $Uninstaller = Join-Path $PSScriptRoot 'uninstall.ps1'
    if (Test-Path -LiteralPath $Uninstaller -PathType Leaf) {
        Copy-Item -LiteralPath $Uninstaller -Destination (Join-Path $InstallDir 'uninstall.ps1') -Force
        Write-Host '    uninstall.ps1'
    }
}

# Files extracted from a downloaded zip carry the Mark of the Web (a Zone.Identifier stream) and
# Copy-Item keeps it. SmartScreen and Smart App Control check it when Claude Code, Codex or Claude
# Desktop start glassbox-hook / glassbox-mcp / glassbox-proxy, and a blocked hook just shows an
# empty app. The user chose to install these files, so the mark is removed from the copies here.
foreach ($f in @($Names | ForEach-Object { Join-Path $InstallDir "$_.exe" }) + @(Join-Path $InstallDir 'uninstall.ps1')) {
    if (Test-Path -LiteralPath $f -PathType Leaf) {
        try { Unblock-File -LiteralPath $f -ErrorAction Stop }
        catch { Write-Warning "Could not remove the downloaded-file mark from ${f}: $($_.Exception.Message)" }
    }
}

# --- 3. PATH -------------------------------------------------------------------------------------
$EnvKey = Open-UserEnvironmentKey ([bool]$AddToPath)
try {
    $UserPath = Get-UserPathRaw $EnvKey
    $OnPath = @($UserPath -split ';' | Where-Object { Test-SamePathEntry $_ $InstallDir }).Count -gt 0
    if ($AddToPath) {
        if ($OnPath) {
            Write-Step 'Install directory is already on the user PATH'
        }
        else {
            Write-Step 'Adding the install directory to the user PATH'
            $Kind = Get-UserPathKind $EnvKey
            $NewPath = if ($UserPath.Trim()) { "$($UserPath.TrimEnd(';'));$InstallDir" } else { $InstallDir }
            $EnvKey.SetValue('Path', $NewPath, $Kind)
            Send-EnvironmentChanged
            $OnPath = $true
        }
        if (-not (@($env:Path -split ';' | Where-Object { Test-SamePathEntry $_ $InstallDir }).Count -gt 0)) {
            $env:Path = "$env:Path;$InstallDir"
        }
    }
}
finally {
    if ($null -ne $EnvKey) { $EnvKey.Close() }
}

# --- 4. Start menu shortcut and autostart --------------------------------------------------------
function New-GlassBoxShortcut([string]$LinkPath) {
    if (-not $LinkPath) { throw 'this account has no Start menu folder' }
    $dir = Split-Path -Parent $LinkPath
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $shell = New-Object -ComObject WScript.Shell
    try {
        $lnk = $shell.CreateShortcut($LinkPath)
        $lnk.TargetPath = Join-Path $InstallDir 'glassbox-app.exe'
        $lnk.WorkingDirectory = $InstallDir
        $lnk.IconLocation = "$(Join-Path $InstallDir 'glassbox-app.exe'),0"
        $lnk.Description = 'GlassBox: watch your coding agents work, live'
        $lnk.Save()
    }
    finally {
        [void][System.Runtime.InteropServices.Marshal]::ReleaseComObject($shell)
    }
}
# A shell folder can be empty (a service account or a profile without a Start menu, as on CI
# runners): then that shortcut is skipped with a warning instead of stopping the install.
function Get-GlassBoxLink([string]$Folder) {
    $dir = [Environment]::GetFolderPath($Folder)
    if (-not $dir) { return $null }
    return Join-Path $dir 'GlassBox.lnk'
}
$StartMenuLink = Get-GlassBoxLink 'Programs'
$StartupLink = Get-GlassBoxLink 'Startup'
$ShortcutMade = $false
$AutostartMade = $false
if (-not $NoShortcut) {
    try {
        New-GlassBoxShortcut $StartMenuLink
        Write-Step 'Added GlassBox to the Start menu'
        $ShortcutMade = $true
    }
    catch { Write-Warning "Could not create the Start menu shortcut: $($_.Exception.Message)" }
}
if ($Autostart) {
    try {
        New-GlassBoxShortcut $StartupLink
        Write-Step 'GlassBox will start when you sign in (Startup folder shortcut)'
        $AutostartMade = $true
    }
    catch { Write-Warning "Could not set up autostart: $($_.Exception.Message)" }
}

# --- 5. Connect Claude ---------------------------------------------------------------------------
$Glassbox = Join-Path $InstallDir 'glassbox.exe'
if (-not $SkipConfigure) {
    Write-Step 'Connecting Claude (glassbox install)'
    $InstallArgs = @('install', '--bin-dir', $InstallDir)
    if ($DesktopOnly) { $InstallArgs += '--desktop' }
    if ($CodeOnly) { $InstallArgs += '--code' }
    if ($Codex) {
        # A target flag limits `glassbox install` to the named targets: keep Desktop and Code too.
        if (-not $DesktopOnly -and -not $CodeOnly) { $InstallArgs += @('--desktop', '--code') }
        $InstallArgs += '--codex'
    }
    if ($NoHooks) { $InstallArgs += '--no-hooks' }
    if ($StreamText) { $InstallArgs += '--stream-text' }
    if ($Replaced) { $InstallArgs += '--binaries-replaced' }
    & $Glassbox @InstallArgs
    if ($LASTEXITCODE -ne 0) {
        throw "glassbox install reported a problem (exit code $LASTEXITCODE). Run `"$Glassbox`" doctor for details."
    }
}

# --- 6. Next steps -------------------------------------------------------------------------------
# The steps that make something appear (restart Claude Desktop, /glassbox on, trusting the Codex
# hooks) depend on what `glassbox install` did, which only it knows (choices of an earlier install
# it kept, Codex already connected, a config already up to date): it lists them itself, just above.
$Cmd = if ($OnPath) { 'glassbox' } else { "& `"$Glassbox`"" }
$Steps = [System.Collections.Generic.List[string]]::new()
if ($SkipConfigure) {
    $Steps.Add("Connect your agents:  $Cmd install")
}
else {
    $Steps.Add('Do the steps "glassbox install" listed above: they make your chats show up in GlassBox.')
}
$Steps.Add("See it work:  $Cmd demo")
$Steps.Add("Check the setup:  $Cmd doctor")
Write-Host ''
Write-Host 'GlassBox is installed.' -ForegroundColor Green
Write-Host ''
Write-Host 'Next steps:'
for ($i = 0; $i -lt $Steps.Count; $i++) {
    Write-Host "  $($i + 1). $($Steps[$i])"
}
if ($AddToPath) {
    Write-Host '     (open a new terminal first if PATH was just changed)'
}
elseif (-not $OnPath) {
    Write-Host '     (re-run with -AddToPath to type plain "glassbox" in any terminal)'
}
Write-Host '  Optional: glassbox wrap --all   (watch your other Claude Desktop MCP servers too)'
Write-Host ''
if ($ShortcutMade) {
    Write-Host 'Start the app from the Start menu (GlassBox) or with "glassbox launch".'
}
if ($AutostartMade) {
    Write-Host 'GlassBox starts when you sign in (delete the GlassBox shortcut in shell:startup to stop that).'
}
else {
    Write-Host 'Tip: re-run with -Autostart to start GlassBox when you sign in, so alerts keep working after a reboot.'
}
Write-Host "If Windows SmartScreen says ""Windows protected your PC"", choose More info > Run anyway (GlassBox is not code-signed yet)."
Write-Host "To uninstall: powershell -ExecutionPolicy Bypass -File `"$(Join-Path $InstallDir 'uninstall.ps1')`""

