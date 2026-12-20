<#
.SYNOPSIS
    Builds the Windows release artifacts.

.DESCRIPTION
    dist\GlassBox-<version>-windows-x64.zip   the five .exe files, install.ps1, uninstall.ps1,
                                              README.md and LICENSE
    dist\glassbox-<version>-windows.mcpb      Claude Desktop extension (MCP server only)

    Zip entries are written with forward slashes (Windows PowerShell 5.1's Compress-Archive
    writes backslashes, which other unzip tools mis-read).

    Code signing (optional; nothing is signed unless one of these is set, and no secret lives in
    the repository):
      GLASSBOX_SIGN_CERT_SHA1      thumbprint of a code-signing certificate in the certificate
                                   store (signtool /sha1), e.g. a hardware token or cloud HSM
      GLASSBOX_SIGN_PFX            path to a .pfx file (signtool /f), with
      GLASSBOX_SIGN_PFX_PASSWORD   its password (signtool /p), if it has one
      GLASSBOX_SIGN_TIMESTAMP_URL  RFC 3161 timestamp server (default http://timestamp.digicert.com)
      GLASSBOX_SIGNTOOL            signtool.exe to use (default: on PATH, else the newest x64 one
                                   in the Windows SDK)
    Every .exe in the zip and the .mcpb is signed (SHA-256, timestamped) and verified.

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

# --- Optional code signing ------------------------------------------------------------------------
$SignArgs = $null
if ($env:GLASSBOX_SIGN_CERT_SHA1) {
    $SignArgs = @('/sha1', $env:GLASSBOX_SIGN_CERT_SHA1)
}
elseif ($env:GLASSBOX_SIGN_PFX) {
    $SignArgs = @('/f', $env:GLASSBOX_SIGN_PFX)
    if ($env:GLASSBOX_SIGN_PFX_PASSWORD) { $SignArgs += @('/p', $env:GLASSBOX_SIGN_PFX_PASSWORD) }
}
$SignTool = $null
if ($SignArgs) {
    if ($env:GLASSBOX_SIGNTOOL) {
        $SignTool = $env:GLASSBOX_SIGNTOOL
    }
    elseif (Get-Command signtool.exe -ErrorAction SilentlyContinue) {
        $SignTool = (Get-Command signtool.exe).Source
    }
    else {
        $Kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
        $SignTool = Get-ChildItem -LiteralPath $Kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.Directory.Name -eq 'x64' } | Sort-Object FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $SignTool -or -not (Test-Path -LiteralPath $SignTool -PathType Leaf)) {
        throw 'Code signing was requested but signtool.exe was not found (install the Windows SDK or set GLASSBOX_SIGNTOOL).'
    }
    Write-Host "==> Signing with $SignTool" -ForegroundColor Cyan
}
else {
    Write-Host '    (not code-signing: set GLASSBOX_SIGN_CERT_SHA1 or GLASSBOX_SIGN_PFX to sign the .exe files)'
}

function Invoke-CodeSign([string[]]$Files) {
    if (-not $SignArgs) { return }
    $Timestamp = if ($env:GLASSBOX_SIGN_TIMESTAMP_URL) { $env:GLASSBOX_SIGN_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
    & $SignTool sign /fd SHA256 /tr $Timestamp /td SHA256 @SignArgs @Files
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed with exit code $LASTEXITCODE" }
    & $SignTool verify /pa @Files
    if ($LASTEXITCODE -ne 0) { throw "signtool verify failed with exit code $LASTEXITCODE" }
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
Invoke-CodeSign @($Names | ForEach-Object { Join-Path $Stage "$_.exe" })
Copy-Item -LiteralPath (Join-Path $Root 'scripts\install.ps1') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'scripts\uninstall.ps1') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'README.md') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'LICENSE') -Destination $Stage
$ZipPath = Join-Path $Dist "$PkgName.zip"
New-ZipFromDirectory $Stage $ZipPath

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
# From the zip's staging copy, so the extension carries the same (signed, when signing) binary.
Copy-Item -LiteralPath (Join-Path $Stage 'glassbox-mcp.exe') -Destination (Join-Path $McpbStage 'server')
Remove-Item -LiteralPath $Stage -Recurse -Force
$McpbPath = Join-Path $Dist "glassbox-$Version-windows.mcpb"
New-ZipFromDirectory $McpbStage $McpbPath
Remove-Item -LiteralPath $McpbStage -Recurse -Force

Write-Host ''
Write-Host '==> Artifacts:' -ForegroundColor Cyan
Get-Item -LiteralPath $ZipPath, $McpbPath | Format-Table Name, Length -AutoSize
