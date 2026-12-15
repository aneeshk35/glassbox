<#
.SYNOPSIS
    Builds the Windows release artifacts.

.DESCRIPTION
    dist\GlassBox-<version>-windows-x64.zip   the five .exe files, install.ps1, uninstall.ps1,
                                              README.md and LICENSE
    dist\glassbox-<version>-windows.mcpb      Claude Desktop extension (MCP server only)

    Zip entries are written with forward slashes (Windows PowerShell 5.1's Compress-Archive
    writes backslashes, which other unzip tools mis-read).

.PARAMETER SkipBuild
    Package the existing target\release binaries without running cargo.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$Names = @('glassbox', 'glassbox-app', 'glassbox-mcp', 'glassbox-proxy', 'glassbox-hook')

$CargoToml = Get-Content -LiteralPath (Join-Path $Root 'Cargo.toml') -Raw
$m = [regex]::Match($CargoToml, '(?m)^version\s*=\s*"([^"]+)"')
if (-not $m.Success) { throw 'Cannot read the workspace version from Cargo.toml' }
$Version = $m.Groups[1].Value
Write-Host "==> GlassBox $Version for Windows x64" -ForegroundColor Cyan

# --- 1. Build ------------------------------------------------------------------------------------
if (-not $SkipBuild) {
    & cargo build --release --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
$Release = Join-Path $TargetDir 'release'
foreach ($n in $Names) {
    if (-not (Test-Path -LiteralPath (Join-Path $Release "$n.exe"))) { throw "Missing $n.exe in $Release" }
}

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

function New-ZipFromDirectory([string]$SourceDir, [string]$ZipPath) {
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    $base = (Resolve-Path -LiteralPath $SourceDir).Path.TrimEnd('\') + '\'
    $stream = [System.IO.File]::Open($ZipPath, [System.IO.FileMode]::CreateNew)
    try {
        $zip = New-Object System.IO.Compression.ZipArchive($stream, [System.IO.Compression.ZipArchiveMode]::Create)
        try {
            Get-ChildItem -LiteralPath $SourceDir -Recurse -File | Sort-Object FullName | ForEach-Object {
                $entryName = $_.FullName.Substring($base.Length).Replace('\', '/')
                [System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $zip, $_.FullName, $entryName, [System.IO.Compression.CompressionLevel]::Optimal) | Out-Null
            }
        }
        finally { $zip.Dispose() }
    }
    finally { $stream.Dispose() }
}

$Dist = Join-Path $Root 'dist'
New-Item -ItemType Directory -Force -Path $Dist | Out-Null

# --- 2. Zip --------------------------------------------------------------------------------------
$PkgName = "GlassBox-$Version-windows-x64"
$Stage = Join-Path $Dist $PkgName
if (Test-Path -LiteralPath $Stage) { Remove-Item -LiteralPath $Stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
foreach ($n in $Names) { Copy-Item -LiteralPath (Join-Path $Release "$n.exe") -Destination $Stage }
Copy-Item -LiteralPath (Join-Path $Root 'scripts\install.ps1') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'scripts\uninstall.ps1') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'README.md') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'LICENSE') -Destination $Stage
$ZipPath = Join-Path $Dist "$PkgName.zip"
New-ZipFromDirectory $Stage $ZipPath
Remove-Item -LiteralPath $Stage -Recurse -Force

# --- 3. MCPB -------------------------------------------------------------------------------------
$McpbStage = Join-Path $Dist 'mcpb-windows'
if (Test-Path -LiteralPath $McpbStage) { Remove-Item -LiteralPath $McpbStage -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $McpbStage 'server') | Out-Null
$Manifest = Get-Content -LiteralPath (Join-Path $Root 'packaging\mcpb\manifest.json') -Raw
$Manifest = [regex]::Replace($Manifest, '"version": "[^"]*"', "`"version`": `"$Version`"")
$Manifest = [regex]::Replace($Manifest, '"platforms": \[[^\]]*\]', '"platforms": ["win32"]')
$Manifest = $Manifest.Replace('"entry_point": "server/glassbox-mcp"', '"entry_point": "server/glassbox-mcp.exe"')
# UTF-8 without BOM.
[System.IO.File]::WriteAllText((Join-Path $McpbStage 'manifest.json'), $Manifest, (New-Object System.Text.UTF8Encoding($false)))
Copy-Item -LiteralPath (Join-Path $Release 'glassbox-mcp.exe') -Destination (Join-Path $McpbStage 'server')
$McpbPath = Join-Path $Dist "glassbox-$Version-windows.mcpb"
New-ZipFromDirectory $McpbStage $McpbPath
Remove-Item -LiteralPath $McpbStage -Recurse -Force

Write-Host ''
Write-Host '==> Artifacts:' -ForegroundColor Cyan
Get-Item -LiteralPath $ZipPath, $McpbPath | Format-Table Name, Length -AutoSize
