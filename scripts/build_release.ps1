[CmdletBinding()]
param(
    [string]$BinDir = "",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $RepoRoot
try {
    # Ensure Rust toolchain is discoverable even in fresh terminals
    $CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -and (Test-Path $CargoBin)) {
        $env:PATH = "$CargoBin;$env:PATH"
    }

    # Parse version from Cargo.toml
    $CargoToml = Get-Content -Raw (Join-Path $RepoRoot "Cargo.toml")
    if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Unable to determine package version from Cargo.toml"
    }

    Write-Host "==> Packaging TS Rebuild v$Version (win-x64)"

    if (-not $SkipBuild) {
        Write-Host "==> Running cargo build --release --locked"
        & cargo build --release --locked
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release --locked failed with exit code $LASTEXITCODE"
        }
    }

    $TargetExe = Join-Path $RepoRoot "target\release\ts-rebuild.exe"
    if (-not (Test-Path $TargetExe)) {
        throw "Release executable not found: $TargetExe"
    }

    # Preserve dist/logs if it already exists; ensure required runtime folders exist
    $DistDir = Join-Path $RepoRoot "dist"
    $DistBinDir = Join-Path $DistDir "bin"
    $DistLicensesDir = Join-Path $DistDir "licenses"
    New-Item -ItemType Directory -Force -Path $DistDir, $DistBinDir, $DistLicensesDir | Out-Null

    Copy-Item -Force $TargetExe (Join-Path $DistDir "ts-rebuild.exe")

    # Resolve FFmpeg and FFprobe into dist/bin/
    foreach ($ToolName in @("ffmpeg.exe", "ffprobe.exe")) {
        $DestTool = Join-Path $DistBinDir $ToolName
        $LegacyFlat = Join-Path $DistDir $ToolName
        $Resolved = $null

        if ($BinDir -and (Test-Path (Join-Path $BinDir $ToolName))) {
            $Resolved = Join-Path $BinDir $ToolName
        } elseif (Test-Path $DestTool) {
            $Resolved = $DestTool
        } elseif (Test-Path $LegacyFlat) {
            Move-Item -Force $LegacyFlat $DestTool
            $Resolved = $DestTool
        } else {
            $FromPath = Get-Command $ToolName -ErrorAction SilentlyContinue
            if ($FromPath) {
                $Resolved = $FromPath.Source
            }
        }

        if (-not $Resolved -or -not (Test-Path $Resolved)) {
            throw "Required media binary not found: $ToolName (provide via -BinDir, dist\bin\, or PATH)"
        }

        if ([System.IO.Path]::GetFullPath($Resolved) -ne [System.IO.Path]::GetFullPath($DestTool)) {
            Copy-Item -Force $Resolved $DestTool
        }
    }

    # Copy third-party licenses without overwriting user logs
    $FontOfl = Join-Path $RepoRoot "assets\fonts\OFL.txt"
    $GplLicense = Join-Path $RepoRoot "assets\licenses\GPL-3.0.txt"
    $Notices = Join-Path $RepoRoot "assets\licenses\THIRD_PARTY_NOTICES.txt"
    foreach ($LicFile in @($FontOfl, $GplLicense, $Notices)) {
        if (-not (Test-Path $LicFile)) {
            throw "Required license file missing: $LicFile"
        }
        Copy-Item -Force $LicFile (Join-Path $DistLicensesDir (Split-Path -Leaf $LicFile))
    }

    # Generate concise portable README.txt inside dist/
    $DistReadme = @"
TS Rebuild v$Version (Portable Windows x64)
=========================================

Quick Start
-----------
1. Double-click ts-rebuild.exe to launch the application.
2. Drop or browse a .ts, .mts, .m2ts, or .mp4 recording and click "Rebuild MP4".

Included Layout
---------------
- ts-rebuild.exe        Native desktop application
- bin\ffmpeg.exe        FFmpeg static media encoder
- bin\ffprobe.exe       FFprobe media analyzer
- licenses\             Third-party software & font licenses (GPL-3.0, OFL-1.1)

Runtime Notes & Dependencies
----------------------------
- FFmpeg/FFprobe are static builds and require no external FFmpeg DLLs.
- ts-rebuild.exe links Windows system/UCRT libraries and VCRUNTIME140.dll
  (Microsoft Visual C++ 2015-2022 x64 Redistributable).
- Diagnostic logs are created on demand inside logs\ next to ts-rebuild.exe,
  or under %LOCALAPPDATA%\TS Rebuild\logs\ if this directory is read-only.
"@
    Set-Content -Path (Join-Path $DistDir "README.txt") -Value $DistReadme -Encoding UTF8

    # Optional PE dependency sanity check when dumpbin is installed
    $VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $VsWhere) {
        $VsPath = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($VsPath) {
            $Dumpbin = Get-ChildItem "$VsPath\VC\Tools\MSVC" -Recurse -Filter "dumpbin.exe" -ErrorAction SilentlyContinue |
                Where-Object { $_.FullName -match "Hostx64\\x64" } |
                Select-Object -First 1 -ExpandProperty FullName
            if ($Dumpbin) {
                Write-Host "==> Runtime DLL audit (dumpbin /dependents):"
                foreach ($BinCheck in @(
                    (Join-Path $DistDir "ts-rebuild.exe"),
                    (Join-Path $DistBinDir "ffmpeg.exe"),
                    (Join-Path $DistBinDir "ffprobe.exe")
                )) {
                    $Dlls = (& $Dumpbin /dependents $BinCheck | Select-String -Pattern "^\s+[^\s]+\.dll$" | ForEach-Object { $_.Line.Trim() })
                    Write-Host ("    {0}: {1}" -f (Split-Path -Leaf $BinCheck), ($Dlls -join ", "))
                }
            }
        }
    }

    # Build clean release ZIP excluding logs/, recordings, and dev artifacts
    $ReleasesDir = Join-Path $RepoRoot "releases"
    New-Item -ItemType Directory -Force -Path $ReleasesDir | Out-Null
    $ArchiveName = "TS-Rebuild-v$Version-win-x64.zip"
    $ArchivePath = Join-Path $ReleasesDir $ArchiveName
    $HashPath = "$ArchivePath.sha256"

    $StageDir = Join-Path $env:TEMP ("ts-rebuild-stage-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $StageDir, (Join-Path $StageDir "bin"), (Join-Path $StageDir "licenses") | Out-Null
    try {
        Copy-Item -Force (Join-Path $DistDir "ts-rebuild.exe") (Join-Path $StageDir "ts-rebuild.exe")
        Copy-Item -Force (Join-Path $DistDir "README.txt") (Join-Path $StageDir "README.txt")
        Copy-Item -Force (Join-Path $DistBinDir "ffmpeg.exe") (Join-Path $StageDir "bin\ffmpeg.exe")
        Copy-Item -Force (Join-Path $DistBinDir "ffprobe.exe") (Join-Path $StageDir "bin\ffprobe.exe")
        Copy-Item -Force (Join-Path $DistLicensesDir "*") (Join-Path $StageDir "licenses\")

        if (Test-Path $ArchivePath) { Remove-Item -Force $ArchivePath }
        Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ArchivePath -CompressionLevel Optimal

        $Hash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        Set-Content -Path $HashPath -Value "$Hash *$ArchiveName" -Encoding ASCII

        Write-Host "==> Staged portable dist/: $DistDir"
        Write-Host "==> Release ZIP:        $ArchivePath"
        Write-Host "==> SHA-256 Checksum:   $Hash"
        Write-Host "==> Checksum File:      $HashPath"
    } finally {
        Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $StageDir
    }
} finally {
    Pop-Location
}
