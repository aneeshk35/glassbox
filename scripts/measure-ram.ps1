<#
.SYNOPSIS
  Measures glassbox-app's memory and CPU without showing a window.

.DESCRIPTION
  Starts glassbox-app on a separate Windows desktop that is never displayed, so no window appears
  on screen and the app cannot take keyboard focus. It still renders with the real GPU driver at
  its default 1280x760 size. Samples the private working set (Task Manager's "Memory" column), the
  working set and private bytes once a second, plays `glassbox demo` scenarios, then stops the app.

  The app runs on an IPC endpoint and data folder of its own (GLASSBOX_SOCKET, GLASSBOX_DATA_DIR in
  a temporary folder), so hooks of Claude Code chats running on the same machine cannot reach it
  and your settings are not touched (-SharedEndpoint uses the usual ones). Exits 1 when a phase's
  peak private working set goes over the budget (-IdleBudget 60, -ActiveBudget 160 MB; -NoBudget
  only reports). scripts/measure-ram.sh does the same on macOS and Linux.

.EXAMPLE
  cargo build --release
  ./scripts/measure-ram.ps1                                   # idle, code demo, city demo
  ./scripts/measure-ram.ps1 -AppArgs '--hud' -Demos city -Label hud
  ./scripts/measure-ram.ps1 -Demos (@('all') * 20) -Speed 50 -Quiet -Label soak
  ./scripts/measure-ram.ps1 -Demos chats,research -PopOuts 2 -Label chats   # 3 chats, 2 windows
  ./scripts/measure-ram.ps1 -Look town -Demos agents -Label town
  ./scripts/measure-ram.ps1 -NoBudget                         # report only, never exit 1
#>
param(
  # Folder with glassbox-app.exe and glassbox.exe (default: the workspace's release build).
  [string]$Bin = $(if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release' } else { Join-Path $PSScriptRoot '..\target\release' }),
  # Extra arguments for glassbox-app, e.g. '--hud' or '--graphics native'.
  [string]$AppArgs = '',
  # Seconds to wait after start before the idle samples.
  [int]$IdleWait = 60,
  # One-second samples per phase.
  [int]$Samples = 30,
  # Demo scenarios to play in order (code, city, agents, all).
  [string[]]$Demos = @('code', 'city'),
  # Prefix for the result lines.
  [string]$Label = 'default',
  # Demo playback speed (0.1 to 50).
  [double]$Speed = 1,
  # Play the demos back to back without sampling during them, then measure once at the end.
  [switch]$Quiet,
  # Chats to pop out into windows of their own as they appear (memory with pop-outs; max 6).
  [int]$PopOuts = 0,
  # Look to measure (deck, town, metro, tank, flaps, window, poster, score); empty: the panels.
  # Written to the temporary data folder's config.toml, so not with -SharedEndpoint.
  [string]$Look = '',
  # Budget for the idle phase's peak private working set, in MB.
  [int]$IdleBudget = 60,
  # Budget for every phase with or after demos, in MB.
  [int]$ActiveBudget = 160,
  # Only report: never exit 1 for memory.
  [switch]$NoBudget,
  # Use the usual IPC endpoint and data folder instead of a temporary pair of its own.
  [switch]$SharedEndpoint
)
$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HiddenDesk {
  [DllImport("user32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern IntPtr CreateDesktopW(string name, IntPtr dev, IntPtr mode, uint flags, uint access, IntPtr sa);
  [DllImport("user32.dll", SetLastError=true)] public static extern bool CloseDesktop(IntPtr h);
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
  public struct STARTUPINFO { public int cb; public string lpReserved; public string lpDesktop; public string lpTitle;
    public int dwX, dwY, dwXSize, dwYSize, dwXCountChars, dwYCountChars, dwFillAttribute, dwFlags;
    public short wShowWindow, cbReserved2; public IntPtr lpReserved2, hStdInput, hStdOutput, hStdError; }
  [StructLayout(LayoutKind.Sequential)]
  public struct PROCESS_INFORMATION { public IntPtr hProcess, hThread; public int dwProcessId, dwThreadId; }
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
  public static extern bool CreateProcessW(string app, string cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags,
    IntPtr env, string cwd, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
  [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h);
  [StructLayout(LayoutKind.Sequential)]
  public struct PMC2 { public uint cb, PageFaultCount; public UIntPtr PeakWorkingSetSize, WorkingSetSize,
    QuotaPeakPagedPoolUsage, QuotaPagedPoolUsage, QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage,
    PagefileUsage, PeakPagefileUsage, PrivateUsage, PrivateWorkingSetSize, SharedCommitUsage; }
  [DllImport("psapi.dll", SetLastError=true)] public static extern bool GetProcessMemoryInfo(IntPtr p, ref PMC2 c, uint cb);
  [DllImport("kernel32.dll", SetLastError=true)] public static extern IntPtr OpenProcess(uint access, bool inherit, int pid);

  public delegate bool EnumProc(IntPtr hwnd, IntPtr lp);
  [DllImport("user32.dll")] public static extern bool EnumDesktopWindows(IntPtr desk, EnumProc cb, IntPtr lp);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out int pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
  // Visible top-level windows of `pid` on the hidden desktop (the main window plus pop-outs).
  public static int Windows(int pid) {
    int n = 0;
    EnumDesktopWindows(Desk, (h, lp) => { int p; GetWindowThreadProcessId(h, out p);
      if (p == pid && IsWindowVisible(h)) n++; return true; }, IntPtr.Zero);
    return n;
  }

  public static IntPtr Desk;
  public static int Launch(string desk, string exe, string args) {
    Desk = CreateDesktopW(desk, IntPtr.Zero, IntPtr.Zero, 0, 0x10000000u /*GENERIC_ALL*/, IntPtr.Zero);
    if (Desk == IntPtr.Zero) throw new Exception("CreateDesktop failed " + Marshal.GetLastWin32Error());
    var si = new STARTUPINFO(); si.cb = Marshal.SizeOf(si); si.lpDesktop = desk;
    PROCESS_INFORMATION pi;
    if (!CreateProcessW(exe, "\"" + exe + "\" " + args, IntPtr.Zero, IntPtr.Zero, false, 0x08000000u /*NO_WINDOW*/,
        IntPtr.Zero, null, ref si, out pi))
      throw new Exception("CreateProcess failed " + Marshal.GetLastWin32Error());
    CloseHandle(pi.hThread); CloseHandle(pi.hProcess);
    return pi.dwProcessId;
  }
  // private working set, working set, private bytes (bytes)
  public static ulong[] Mem(int pid) {
    IntPtr h = OpenProcess(0x1000 /*QUERY_LIMITED*/ | 0x0010 /*VM_READ*/, false, pid);
    if (h == IntPtr.Zero) return null;
    var c = new PMC2(); c.cb = (uint)Marshal.SizeOf(c);
    bool ok = GetProcessMemoryInfo(h, ref c, c.cb); CloseHandle(h);
    if (!ok) return null;
    return new ulong[] { (ulong)c.PrivateWorkingSetSize, (ulong)c.WorkingSetSize, (ulong)c.PrivateUsage };
  }
}
'@

$script:Results = @()
$script:OverBudget = $false

function Measure-Phase([int]$appPid, [string]$name, [int]$n, [int]$budget) {
  $rows = @()
  $p = Get-Process -Id $appPid
  $cpu0 = $p.CPU; $t0 = Get-Date
  for ($i = 0; $i -lt $n; $i++) {
    $m = [HiddenDesk]::Mem($appPid)
    if ($null -eq $m) { throw "app exited during $name" }
    $rows += [pscustomobject]@{ pws = $m[0] / 1MB; ws = $m[1] / 1MB; pb = $m[2] / 1MB }
    Start-Sleep -Milliseconds 1000
  }
  $p.Refresh()
  $cpuPct = 100 * ($p.CPU - $cpu0) / ((Get-Date) - $t0).TotalSeconds
  $last = $rows[-1]
  $peak = ($rows | Measure-Object pws -Maximum).Maximum
  $over = ''
  if (-not $NoBudget -and $peak -gt $budget) {
    $over = "  OVER the $budget MB budget"
    $script:OverBudget = $true
  }
  $line = '{0,-28} pws {1,6:N1} (peak {2,6:N1})  ws {3,6:N1}  private bytes {4,6:N1}  cpu {5,5:N2}%{6}' -f `
    "$Label/$name", $last.pws, $peak, $last.ws, $last.pb, $cpuPct, $over
  $script:Results += $line
  $line
}

function Start-Demo([string]$scenario) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = Join-Path $Bin 'glassbox.exe'
  # --no-launch: a demo never starts another app (on the usual endpoint, in a window).
  $psi.Arguments = "demo --scenario $scenario --speed $Speed --no-launch"
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
  $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
  return [System.Diagnostics.Process]::Start($psi)
}

$desk = "GlassBoxBench$PID"
$work = $null
if (-not $SharedEndpoint) {
  # Its own endpoint (a pipe name) and data folder; the app and the demos inherit them.
  $work = Join-Path ([System.IO.Path]::GetTempPath()) "glassbox-ram-$PID"
  New-Item -ItemType Directory -Force (Join-Path $work 'data') | Out-Null
  $env:GLASSBOX_SOCKET = "glassbox-ram-$PID"
  $env:GLASSBOX_DATA_DIR = Join-Path $work 'data'
  if ($Look) {
    [System.IO.File]::WriteAllText((Join-Path $work 'data\config.toml'), "version = 3`n`n[appearance]`nlook = `"$Look`"`n")
  }
}
$appExe = (Resolve-Path (Join-Path $Bin 'glassbox-app.exe')).Path
# The app inherits this process's environment: ask it for pop-outs (memory with several windows).
$env:GLASSBOX_MEASURE_POPOUTS = "$PopOuts"
$appPid = [HiddenDesk]::Launch($desk, $appExe, $AppArgs)
Remove-Item Env:GLASSBOX_MEASURE_POPOUTS -ErrorAction SilentlyContinue
"launched glassbox-app pid $appPid on hidden desktop $desk ($AppArgs, $PopOuts pop-outs)"
try {
  Start-Sleep -Seconds $IdleWait
  Measure-Phase $appPid 'idle' $Samples $IdleBudget
  $mods = (Get-Process -Id $appPid).Modules.ModuleName
  'graphics modules: ' + (($mods | Where-Object { $_ -match '^(ig|nv|opengl|d3d|dxgi|vulkan|atio)' }) -join ', ')
  foreach ($d in $Demos) {
    $demo = Start-Demo $d
    if ($Quiet) { [void]$demo.WaitForExit(240000); continue }
    Measure-Phase $appPid "during-$d" $Samples $ActiveBudget
    if (-not $demo.WaitForExit(240000)) { $demo.Kill(); "demo $d timed out" }
    'demo {0}: exit {1} {2}' -f $d, $demo.ExitCode, ($demo.StandardError.ReadToEnd().Trim() -replace '\s+', ' ')
    Start-Sleep -Seconds 10
    Measure-Phase $appPid "after-$d" 10 $ActiveBudget
    "windows after ${d}: $([HiddenDesk]::Windows($appPid))"
  }
  if ($Quiet) { Start-Sleep -Seconds 10; Measure-Phase $appPid "after-$($Demos.Count)-demos" 10 $ActiveBudget }
} finally {
  Stop-Process -Id $appPid -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 500
  [void][HiddenDesk]::CloseDesktop([HiddenDesk]::Desk)
  "stopped pid $appPid"
  if ($work) {
    Remove-Item Env:GLASSBOX_SOCKET, Env:GLASSBOX_DATA_DIR -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
  }
}

''
$checked = if ($NoBudget) { 'not checked' } else { 'checked' }
"summary ($Label, budgets: idle $IdleBudget MB, active $ActiveBudget MB, $checked):"
$script:Results | ForEach-Object { "  $_" }
if ($script:OverBudget) {
  Write-Error 'measure-ram: over budget' -ErrorAction Continue
  exit 1
}
