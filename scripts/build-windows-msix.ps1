<#
.SYNOPSIS
    Build a Microsoft Store / sideload MSIX package for SotF Systemwide on Windows.

.DESCRIPTION
    Builds sotf-daemon.exe, sotf-tray.exe, sotf-ctl.exe, and (when ../sotf-daw
    is present) sotf-external-plugin-worker.exe, stages the MSIX layout from
    builds\windows\AppxManifest.xml, stamps the workspace version and target
    architecture, and packs dist\sotf-systemwide-<version>-windows-<arch>.msix
    using makeappx.exe from the Windows SDK.

    For Microsoft Store submission, upload the unsigned .msix directly to
    Partner Center (Microsoft signs it with the Store certificate). For local
    sideload testing, pass -SignCert <path.pfx> (and optionally -SignPassword).

.EXAMPLE
    .\scripts\build-windows-msix.ps1 -Arch x64 -Configuration Dist
.EXAMPLE
    .\scripts\build-windows-msix.ps1 -Arch arm64 -Configuration Dist -SkipBuild
#>

[CmdletBinding()]
param(
    [ValidateSet("x64", "arm64")]
    [string]$Arch = $(if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }),

    [ValidateSet("Dist", "Release", "Debug")]
    [string]$Configuration = "Dist",

    [switch]$SkipBuild,
    [switch]$Asio,
    [string]$SignCert = "",
    [string]$SignPassword = "",
    [string]$OutputDir = ""
)

$ErrorActionPreference = "Stop"

$ScriptDir   = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectRoot = Split-Path -Parent $ScriptDir
if (-not $OutputDir) { $OutputDir = Join-Path $ProjectRoot "dist" }

$Target = if ($Arch -eq "arm64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
$ProfileDir = $Configuration.ToLowerInvariant()

function Get-WorkspaceVersion {
    $toml = Get-Content -Raw (Join-Path $ProjectRoot "Cargo.toml")
    if ($toml -match '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw "Could not extract [workspace.package] version from Cargo.toml"
}

function Find-WindowsSdkTool {
    param([string]$ToolName)
    $cmd = Get-Command $ToolName -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }

    $kitRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $kitRoot) {
        $candidates = Get-ChildItem -Path $kitRoot -Recurse -Filter $ToolName -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending
        $preferred = $candidates | Where-Object { $_.FullName -match "\\x64\\" } | Select-Object -First 1
        if ($preferred) { return $preferred.FullName }
        if ($candidates) { return $candidates[0].FullName }
    }
    throw "$ToolName not found. Install the Windows 10/11 SDK (App Certification Kit / MSIX tools)."
}

$Version = Get-WorkspaceVersion
$MsixVersion = "$Version.0"
Write-Host "[INFO] Packaging SotF Systemwide MSIX v$MsixVersion ($Arch, $Configuration)" -ForegroundColor Cyan

if (-not $SkipBuild) {
    $buildArgs = @(
        "-ExecutionPolicy", "Bypass",
        "-File", (Join-Path $ScriptDir "build-windows.ps1"),
        "-Arch", $Arch,
        "-Configuration", $Configuration,
        "-NoPackage"
    )
    if ($Asio) { $buildArgs += "-Asio" }
    & powershell @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "build-windows.ps1 failed (exit $LASTEXITCODE)" }

    $dawManifest = Join-Path (Split-Path -Parent $ProjectRoot) "sotf-daw\Cargo.toml"
    if (Test-Path $dawManifest) {
        Write-Host "[INFO] Building sotf-external-plugin-worker.exe and sotf-windows-sandbox-launcher.exe..." -ForegroundColor Cyan
        $workerArgs = @(
            "build", "--manifest-path", $dawManifest,
            "--target", $Target,
            "--target-dir", (Join-Path $ProjectRoot "target"),
            "-p", "sotf-host",
            "--features", "external-plugin-clap,external-plugin-vst3",
            "--bin", "sotf-external-plugin-worker",
            "--bin", "sotf-windows-sandbox-launcher"
        )
        switch ($Configuration) {
            "Release" { $workerArgs += "--release" }
            "Dist"    { $workerArgs += @("--profile", "dist") }
        }
        & cargo @workerArgs
        if ($LASTEXITCODE -ne 0) {
            throw "sotf-host external plugin worker/sandbox build failed (exit $LASTEXITCODE)"
        }
    }
}

$BinDir = Join-Path $ProjectRoot "target\$Target\$ProfileDir"
$RequiredBins = @("sotf-daemon.exe", "sotf-tray.exe", "sotf-ctl.exe")
foreach ($bin in $RequiredBins) {
    $binPath = Join-Path $BinDir $bin
    if (-not (Test-Path $binPath)) {
        throw "Required binary missing: $binPath"
    }
}

$MakeAppx = Find-WindowsSdkTool "makeappx.exe"
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null

$StagingDir = Join-Path $OutputDir ".msix-staging-$Version-$Arch"
if (Test-Path $StagingDir) { Remove-Item -Recurse -Force $StagingDir }
New-Item -ItemType Directory -Force -Path $StagingDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $StagingDir "assets") | Out-Null

try {
    foreach ($bin in $RequiredBins) {
        Copy-Item (Join-Path $BinDir $bin) -Destination $StagingDir
    }
    $workerPath = Join-Path $BinDir "sotf-external-plugin-worker.exe"
    if (Test-Path $workerPath) {
        Copy-Item $workerPath -Destination $StagingDir
    }
    $launcherPath = Join-Path $BinDir "sotf-windows-sandbox-launcher.exe"
    if (Test-Path $launcherPath) {
        Copy-Item $launcherPath -Destination $StagingDir
    }

    # Copy MSIX Store visual assets from builds\windows\assets or sibling ../sotf/builds/windows/assets
    $LocalAssets = Join-Path $ProjectRoot "builds\windows\assets"
    $SiblingAssets = Join-Path (Split-Path -Parent $ProjectRoot) "sotf\builds\windows\assets"
    $AssetSource = if (Test-Path $LocalAssets) { $LocalAssets } elseif (Test-Path $SiblingAssets) { $SiblingAssets } else { "" }
    if (-not $AssetSource) {
        throw "MSIX visual assets not found in $LocalAssets or $SiblingAssets"
    }
    foreach ($png in @("sotf-44x44.png", "sotf-150x150.png", "sotf-310x150.png")) {
        $srcPng = Join-Path $AssetSource $png
        if (-not (Test-Path $srcPng)) { throw "Missing MSIX asset: $srcPng" }
        Copy-Item $srcPng -Destination (Join-Path $StagingDir "assets\$png")
    }

    # Stage third-party notices if available
    $NoticesSrc = Join-Path (Split-Path -Parent $ProjectRoot) "sotf-daw\crates\sotf-plugins\crates\sotf-plugin-denoiser\notices"
    if (Test-Path $NoticesSrc) {
        Copy-Item -Recurse $NoticesSrc -Destination (Join-Path $StagingDir "notices")
    }

    # Stamp AppxManifest.xml with workspace version and target ProcessorArchitecture
    $ManifestSrc = Join-Path $ProjectRoot "builds\windows\AppxManifest.xml"
    [xml]$Xml = Get-Content -Raw $ManifestSrc
    $Xml.Package.Identity.Version = $MsixVersion
    $Xml.Package.Identity.ProcessorArchitecture = $Arch
    $ManifestDst = Join-Path $StagingDir "AppxManifest.xml"
    $Xml.Save($ManifestDst)

    $MsixPath = Join-Path $OutputDir "sotf-systemwide-$Version-windows-$Arch.msix"
    if (Test-Path $MsixPath) { Remove-Item -Force $MsixPath }

    Write-Host "[INFO] Running makeappx.exe pack -> $MsixPath" -ForegroundColor Cyan
    & $MakeAppx pack /d $StagingDir /p $MsixPath /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx.exe failed (exit $LASTEXITCODE)" }

    if ($SignCert) {
        $SignTool = Find-WindowsSdkTool "signtool.exe"
        Write-Host "[INFO] Signing MSIX for local sideload testing with $SignCert" -ForegroundColor Cyan
        $signArgs = @("sign", "/fd", "SHA256", "/f", $SignCert)
        if ($SignPassword) { $signArgs += @("/p", $SignPassword) }
        $signArgs += $MsixPath
        & $SignTool @signArgs
        if ($LASTEXITCODE -ne 0) { throw "signtool.exe failed (exit $LASTEXITCODE)" }
    } else {
        Write-Host "[INFO] MSIX created unsigned (ready for Microsoft Store Partner Center upload & Microsoft signing)." -ForegroundColor Green
    }

    Write-Host "[SUCCESS] MSIX package created: $MsixPath" -ForegroundColor Green
}
finally {
    if (Test-Path $StagingDir) { Remove-Item -Recurse -Force $StagingDir }
}
