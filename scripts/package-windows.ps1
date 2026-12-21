<#
.SYNOPSIS
    Builds the Windows release artifacts.

.DESCRIPTION
    dist\GlassBox-<version>-windows-x64.zip   the five .exe files, install.ps1, uninstall.ps1,
                                              README.md, LICENSE, THIRD_PARTY_LICENSES.md,
                                              CHANGELOG.md and docs\*.md + docs\images (the
                                              README links to them)
    dist\glassbox-<version>-windows.mcpb      Claude Desktop extension (MCP server, LICENSE,
                                              THIRD_PARTY_LICENSES.md)

    Zip entries are written with forward slashes (Windows PowerShell 5.1's Compress-Archive
    writes backslashes, which other unzip tools mis-read).

    Code signing (optional; nothing is signed unless one of these is set, and no secret lives in
    the repository):
      GLASSBOX_SIGN_CERT_SHA1      thumbprint of a code-signing certificate in the certificate
                                   store (signtool /sha1), e.g. a hardware token or cloud HSM
      GLASSBOX_SIGN_PFX            path to a .pfx file (signtool /f), with
      GLASSBOX_SIGN_PFX_PASSWORD   its password, if it has one. The password never goes on a
                                   command line (where other processes could read it): a
                                   protected .pfx is imported into Cert:\CurrentUser\My for the
                                   signing, used by thumbprint (signtool /sha1) and removed with
                                   its key afterwards
      GLASSBOX_SIGN_TIMESTAMP_URL  RFC 3161 timestamp server (default http://timestamp.digicert.com)
      GLASSBOX_SIGNTOOL            signtool.exe to use (default: on PATH, else the newest x64 one
                                   in the Windows SDK)
    Every .exe in the zip and the .mcpb is signed (SHA-256, timestamped) and verified.

    The binaries are built with the C runtime linked statically (-C target-feature=+crt-static),
    so they do not need the Visual C++ redistributable. Packaging fails if any of them still
    imports a Visual C++ runtime DLL (VCRUNTIME*.dll, MSVCP*.dll and the like).

.PARAMETER SkipBuild
    Package the existing target\release binaries without running cargo. They must have been
    built with +crt-static (the runtime check above still applies).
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

# Names of the DLLs a PE file imports (normal and delay-load import tables).
function Get-PeImportNames([string]$Path) {
    $bytes = [System.IO.File]::ReadAllBytes((Resolve-Path -LiteralPath $Path).ProviderPath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) { throw "${Path}: not a PE file" }
    $pe = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($pe -lt 0 -or $pe + 24 -gt $bytes.Length -or [BitConverter]::ToUInt32($bytes, $pe) -ne 0x00004550) {
        throw "${Path}: no PE signature"
    }
    $coff = $pe + 4
    $sectionCount = [BitConverter]::ToUInt16($bytes, $coff + 2)
    $optSize = [BitConverter]::ToUInt16($bytes, $coff + 16)
    $opt = $coff + 20
    $dirs = switch ([BitConverter]::ToUInt16($bytes, $opt)) {
        0x10b { $opt + 96 }    # PE32
        0x20b { $opt + 112 }   # PE32+
        default { throw "${Path}: unknown optional header" }
    }
    $sectionTable = $opt + $optSize
    $toOffset = {
        param([uint32]$Rva)
        for ($i = 0; $i -lt $sectionCount; $i++) {
            $s = $sectionTable + 40 * $i
            $va = [BitConverter]::ToUInt32($bytes, $s + 12)
            $size = [Math]::Max([BitConverter]::ToUInt32($bytes, $s + 8), [BitConverter]::ToUInt32($bytes, $s + 16))
            if ($Rva -ge $va -and $Rva -lt $va + $size) {
                return [int]($Rva - $va + [BitConverter]::ToUInt32($bytes, $s + 20))
            }
        }
        throw "${Path}: RVA 0x$('{0:x}' -f $Rva) is outside every section"
    }
    $names = New-Object System.Collections.Generic.List[string]
    # Data directory 1: import table (20-byte descriptors, name RVA at +12).
    # Data directory 13: delay-load import table (32-byte descriptors, name RVA at +4).
    foreach ($d in @(@{ Index = 1; Size = 20; Name = 12 }, @{ Index = 13; Size = 32; Name = 4 })) {
        $rva = [BitConverter]::ToUInt32($bytes, $dirs + 8 * $d.Index)
        if ($rva -eq 0) { continue }
        $off = & $toOffset $rva
        while ($true) {
            $nameRva = [BitConverter]::ToUInt32($bytes, $off + $d.Name)
            if ($nameRva -eq 0) { break }
            $start = & $toOffset $nameRva
            $end = $start
            while ($bytes[$end] -ne 0) { $end++ }
            $names.Add([System.Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start))
            $off += $d.Size
        }
    }
    return , $names.ToArray()
}

# --- 1. Build ------------------------------------------------------------------------------------
if (-not $SkipBuild) {
    # Static C runtime: the exes must start on a Windows machine without the Visual C++
    # redistributable (Claude Code runs glassbox-hook, Claude Desktop runs glassbox-mcp).
    $SavedRustFlags = $env:RUSTFLAGS
    if ("$env:RUSTFLAGS" -notmatch 'crt-static') {
        $env:RUSTFLAGS = ("$env:RUSTFLAGS -C target-feature=+crt-static").Trim()
    }
    try {
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    }
    finally {
        $env:RUSTFLAGS = $SavedRustFlags
    }
}
$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
$Release = Join-Path $TargetDir 'release'
foreach ($n in $Names) {
    if (-not (Test-Path -LiteralPath (Join-Path $Release "$n.exe"))) { throw "Missing $n.exe in $Release" }
}

# --- 1b. No Visual C++ runtime DLLs --------------------------------------------------------------
$VcRuntime = '^(vcruntime|msvcp|vcomp|concrt|vccorlib)\d.*\.dll$'
foreach ($n in $Names) {
    $imports = Get-PeImportNames (Join-Path $Release "$n.exe")
    $bad = @($imports | Where-Object { $_ -match $VcRuntime })
    if ($bad.Count -gt 0) {
        throw ("$n.exe imports $($bad -join ', '), so it needs the Visual C++ redistributable. " +
            'Build with RUSTFLAGS="-C target-feature=+crt-static" (this script does unless -SkipBuild).')
    }
    Write-Host "    $n.exe imports: $(($imports | Sort-Object -Unique) -join ', ')"
}

# --- Optional code signing ------------------------------------------------------------------------
$SignArgs = $null
if ($env:GLASSBOX_SIGN_CERT_SHA1) {
    $SignArgs = @('/sha1', $env:GLASSBOX_SIGN_CERT_SHA1)
}
elseif ($env:GLASSBOX_SIGN_PFX) {
    if (-not (Test-Path -LiteralPath $env:GLASSBOX_SIGN_PFX -PathType Leaf)) {
        throw "GLASSBOX_SIGN_PFX: no such file: $env:GLASSBOX_SIGN_PFX"
    }
    # A password-protected .pfx is imported for the signing instead (see Invoke-CodeSign), so
    # the password is never put on signtool's command line.
    $SignArgs = @('/f', $env:GLASSBOX_SIGN_PFX)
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
    $ToolArgs = $SignArgs
    $Store = 'Cert:\CurrentUser\My'
    # Thumbprints this run added to the store (the .pfx's certificates that were not there yet).
    $ToRemove = @()
    try {
        if (-not $env:GLASSBOX_SIGN_CERT_SHA1 -and $env:GLASSBOX_SIGN_PFX_PASSWORD) {
            # Into the user's own store for this run only; certificates that were already there
            # (same thumbprint) are left in place afterwards.
            $Password = ConvertTo-SecureString -String $env:GLASSBOX_SIGN_PFX_PASSWORD -AsPlainText -Force
            $Pfx = Get-PfxData -FilePath $env:GLASSBOX_SIGN_PFX -Password $Password
            $Signer = @($Pfx.EndEntityCertificates) | Select-Object -First 1
            if (-not $Signer) { throw "GLASSBOX_SIGN_PFX: no certificate in $env:GLASSBOX_SIGN_PFX" }
            $Before = @(Get-ChildItem -LiteralPath $Store | ForEach-Object { $_.Thumbprint })
            $ToRemove = @(@($Pfx.EndEntityCertificates) + @($Pfx.OtherCertificates) |
                Where-Object { $_ -and $Before -notcontains $_.Thumbprint } | ForEach-Object { $_.Thumbprint })
            Import-PfxCertificate -FilePath $env:GLASSBOX_SIGN_PFX -CertStoreLocation $Store -Password $Password | Out-Null
            $ToolArgs = @('/sha1', $Signer.Thumbprint)
        }
        & $SignTool sign /fd SHA256 /tr $Timestamp /td SHA256 @ToolArgs @Files
        if ($LASTEXITCODE -ne 0) { throw "signtool sign failed with exit code $LASTEXITCODE" }
    }
    finally {
        foreach ($t in $ToRemove) {
            $c = Join-Path $Store $t
            if (Test-Path -LiteralPath $c) { Remove-Item -LiteralPath $c -DeleteKey -ErrorAction SilentlyContinue }
        }
    }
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
Copy-Item -LiteralPath (Join-Path $Root 'THIRD_PARTY_LICENSES.md') -Destination $Stage
Copy-Item -LiteralPath (Join-Path $Root 'CHANGELOG.md') -Destination $Stage
# The docs the README links to (every docs\*.md and the screenshot), in docs\ as in the repository
# so the README's links work from the unpacked zip.
$StageDocs = Join-Path $Stage 'docs'
New-Item -ItemType Directory -Force -Path (Join-Path $StageDocs 'images') | Out-Null
Get-ChildItem -LiteralPath (Join-Path $Root 'docs') -Filter '*.md' -File |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination $StageDocs }
Get-ChildItem -LiteralPath (Join-Path $Root 'docs\images') -File |
    ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $StageDocs 'images') }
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
# The license notices travel with the binary.
Copy-Item -LiteralPath (Join-Path $Root 'LICENSE') -Destination $McpbStage
Copy-Item -LiteralPath (Join-Path $Root 'THIRD_PARTY_LICENSES.md') -Destination $McpbStage
Remove-Item -LiteralPath $Stage -Recurse -Force
$McpbPath = Join-Path $Dist "glassbox-$Version-windows.mcpb"
New-ZipFromDirectory $McpbStage $McpbPath
Remove-Item -LiteralPath $McpbStage -Recurse -Force

Write-Host ''
Write-Host '==> Artifacts:' -ForegroundColor Cyan
Get-Item -LiteralPath $ZipPath, $McpbPath | Format-Table Name, Length -AutoSize
