#!/usr/bin/env pwsh
# One-shot Weylus desktop release build (Windows-first, Tauri v2).
#
# Orchestrates, fail-fast:
#   1. Preflight  -> JDK present, ffmpeg dist is NVENC-enabled
#   2. Android APK  -> desktop/src-tauri/resources/weylus-shell.apk
#   3. Signed MTT VDD virtual-display driver -> desktop/src-tauri/resources/driver/
#   4. Bundled adb (platform-tools) -> desktop/src-tauri/resources/adb/
#   5. Tauri bundle (msi + nsis) under target/release/bundle/
#
# ffmpeg (WITH h264_nvenc/hevc_nvenc) is built + STATICALLY linked by cargo's build.rs from
# deps/ during step 5 — there are no ffmpeg DLLs to ship (NVENC calls the system NVIDIA driver's
# nvEncodeAPI64.dll at runtime). The driver is installed IN-APP (Settings panel -> pnputil, which
# self-elevates via UAC), so no custom NSIS install hook is needed here.
#
# NOT signed: this build produces an UNSIGNED installer + the app exe is unsigned (no code-signing
# cert available). SmartScreen will warn on first run. TODO(signing): once a cert exists, wire
# `signtool sign` on the produced .msi/.exe (and set tauri.conf.json bundle.windows.certificateThumbprint).
#
# Signing: this build ships AS-IS / UNSIGNED by default — the app + installer are unsigned
# (SmartScreen warns) and, with no Android keystore configured, the apk is DEBUG-signed. That's
# fine for personal/side-load use. Pass -RequireSigning to instead HALT unless a release keystore
# is configured (flip this on once a code-signing cert / keystore exists).
#
# Usage:  pwsh scripts/build_release.ps1 [-RequireSigning]

param([switch]$RequireSigning)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# --- paths -------------------------------------------------------------------
$RepoRoot   = Split-Path -Parent $PSScriptRoot
$Android    = Join-Path $RepoRoot 'android'
$Desktop    = Join-Path $RepoRoot 'desktop'
$Resources  = Join-Path $Desktop 'src-tauri\resources'
$DriverDir  = Join-Path $Resources 'driver'
$AdbDir     = Join-Path $Resources 'adb'
$ApkDest    = Join-Path $Resources 'weylus-shell.apk'

# --- pinned MTT VDD signed driver -------------------------------------------
# VirtualDrivers/Virtual-Display-Driver (MIT, SignPath-signed). This is the driver the code
# actually drives (src/virtual_display/idd_ipc.rs -> MTTVirtualDisplayPipe). The "Driver.Only"
# zip holds MttVDD.inf/.cat/.dll + vdd_settings.xml — bundleable + `pnputil /add-driver`-able.
$DriverVersion = '25.7.23'
$DriverUrl     = 'https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/25.7.23/VirtualDisplayDriver-x86.Driver.Only.zip'
$DriverSha256  = 'E24210692B442B39AF763536330CE78B423F19342B7A7792C26DE3944E418B3A'

function Log  ($m) { Write-Host "==> $m" -ForegroundColor Cyan }
function Warn ($m) { Write-Host "WARN: $m" -ForegroundColor Yellow }

New-Item -ItemType Directory -Force -Path $Resources | Out-Null

# =============================================================================
# 1. Preflight
# =============================================================================
Log 'Preflight checks'

# JDK (gradlew needs one). If current JAVA_HOME is > Java 21 (unsupported by Gradle 8), pick an installed JDK 21/17.
if (Test-Path 'E:\Apps\scoop\apps\temurin21-jdk\current') {
    $ver = & (Join-Path ($env:JAVA_HOME ?? "") 'bin\java.exe') -version 2>&1 | Out-String
    if ($ver -match '"2[5-9]' -or -not ($env:JAVA_HOME)) {
        $env:JAVA_HOME = 'E:\Apps\scoop\apps\temurin21-jdk\current'
        $env:PATH = "$env:JAVA_HOME\bin;$env:PATH"
    }
}
$javaOk = ($env:JAVA_HOME) -and (Test-Path (Join-Path $env:JAVA_HOME 'bin\java.exe'))
if (-not $javaOk) { $javaOk = [bool](Get-Command java -ErrorAction SilentlyContinue) }
if (-not $javaOk) {
    throw "No JDK found. Set JAVA_HOME to a JDK 17-21 install (gradlew needs it), or put java on PATH."
}

# ffmpeg must be the NVENC build. build.rs skips rebuilding deps/dist_windows if it already exists,
# so a stale software-only (e.g. restored dist_windows.noHW.bak) dir would silently ship without
# hardware encoding. Catch that here rather than in a user's laggy stream.
$avcodec = Join-Path $RepoRoot 'deps\dist_windows\lib\avcodec.lib'
if (Test-Path $avcodec) {
    if (Select-String -Path $avcodec -Pattern 'h264_nvenc' -Quiet) {
        Log 'ffmpeg NVENC present (h264_nvenc found in dist_windows).'
    } else {
        throw "deps/dist_windows ffmpeg has NO NVENC (h264_nvenc missing). Delete deps/dist_windows " +
              "and let build.rs rebuild it (deps/build.sh enables --enable-nvenc) so the release ships HW encoding."
    }
} else {
    Warn "deps/dist_windows not built yet; build.rs will build ffmpeg (with NVENC) from deps/ during the Tauri build."
}

# =============================================================================
# 2. Android APK
# =============================================================================
Log 'Building Android APK'
# A shareable installer must ship a RELEASE-signed apk. gradle falls back to the debug keystore
# when none is configured (so devs can build), which silently produces a debug-signed "release"
# apk — gate that behind an explicit -AllowUnsigned so a real release can't ship it by accident.
$hasSigning = (Test-Path (Join-Path $Android 'keystore.properties')) -or [bool]$env:WEYLUS_KEYSTORE
if (-not $hasSigning) {
    if ($RequireSigning) {
        throw "No Android release signing configured (android/keystore.properties or `$env:WEYLUS_KEYSTORE), " +
              "and -RequireSigning was passed. Configure a keystore or drop -RequireSigning."
    }
    Warn 'No release keystore -> DEBUG-signed apk + UNSIGNED installer. Shipping as-is (side-load only).'
}

$gradlew = Join-Path $Android 'gradlew.bat'
Push-Location $Android
try {
    & $gradlew assembleRelease
    $apkSrc = Join-Path $Android 'app\build\outputs\apk\release\app-release.apk'
    if (-not (Test-Path $apkSrc)) {
        throw "assembleRelease produced no app-release.apk at $apkSrc."
    }
    Copy-Item $apkSrc $ApkDest -Force
    Log "APK staged -> $ApkDest"
}
finally { Pop-Location }

# =============================================================================
# 3. MTT VDD virtual-display driver
# =============================================================================
Log "Staging MTT VDD driver $DriverVersion"
New-Item -ItemType Directory -Force -Path $DriverDir | Out-Null

$driverStaged = $false
$tmpZip = Join-Path $env:TEMP "vdd-$DriverVersion.zip"
$tmpEx  = Join-Path $env:TEMP "vdd-$DriverVersion-extract"
try {
    Invoke-WebRequest -Uri $DriverUrl -OutFile $tmpZip -UseBasicParsing

    if ($DriverSha256) {
        $got = (Get-FileHash $tmpZip -Algorithm SHA256).Hash
        if ($got -ne $DriverSha256.ToUpper()) {
            throw "driver zip SHA256 mismatch: expected $DriverSha256, got $got"
        }
    } else {
        Warn "driver zip SHA256 not pinned - integrity NOT verified."
    }

    if (Test-Path $tmpEx) { Remove-Item $tmpEx -Recurse -Force }
    Expand-Archive -Path $tmpZip -DestinationPath $tmpEx -Force

    # Find MttVDD.inf and copy it + its siblings (.cat/.dll are the IddCx package; .xml is the
    # settings template we place at C:\VirtualDisplayDriver\ on install). No .sys — IddCx is UMDF.
    $inf = Get-ChildItem $tmpEx -Recurse -Filter '*.inf' | Select-Object -First 1
    if (-not $inf) { throw "no .inf found inside driver zip $DriverUrl" }
    $pkgDir = $inf.Directory.FullName
    Get-ChildItem $pkgDir -File | Where-Object { $_.Extension -in '.inf', '.cat', '.sys', '.dll', '.xml' } |
        ForEach-Object { Copy-Item $_.FullName (Join-Path $DriverDir $_.Name) -Force }
    $driverStaged = $true
    Log "Driver staged -> $DriverDir"
}
catch {
    Warn "driver download/extract failed: $($_.Exception.Message)"
    Warn "Pre-populate $DriverDir manually with MttVDD.inf/.cat/.dll (+ vdd_settings.xml), or fix the URL."
}
finally {
    Remove-Item $tmpZip -ErrorAction SilentlyContinue
    Remove-Item $tmpEx -Recurse -ErrorAction SilentlyContinue
}

if (-not $driverStaged) {
    if (Get-ChildItem $DriverDir -Filter '*.inf' -ErrorAction SilentlyContinue) {
        Warn "using pre-existing driver files already in $DriverDir."
    } else {
        throw "driver not staged and $DriverDir has no .inf - cannot continue."
    }
}
# Don't ship the git placeholder inside the installer.
Remove-Item (Join-Path $DriverDir '.gitkeep') -ErrorAction SilentlyContinue

# =============================================================================
# 4. Bundled adb (platform-tools)
# =============================================================================
Log 'Staging adb (Android platform-tools)'
New-Item -ItemType Directory -Force -Path $AdbDir | Out-Null
# ponytail: "latest" URL, not version-pinned. adb is backward-compatible and rarely breaks; pin to
# platform-tools_r<ver>-windows.zip if a reproducible adb version is ever required.
$ptZip = Join-Path $env:TEMP 'weylus-platform-tools.zip'
$ptEx  = Join-Path $env:TEMP 'weylus-platform-tools'
try {
    Invoke-WebRequest 'https://dl.google.com/android/repository/platform-tools-latest-windows.zip' -OutFile $ptZip -UseBasicParsing
    if (Test-Path $ptEx) { Remove-Item $ptEx -Recurse -Force }
    Expand-Archive -Path $ptZip -DestinationPath $ptEx -Force
    # adb.exe needs its two USB helper DLLs beside it.
    foreach ($f in 'adb.exe', 'AdbWinApi.dll', 'AdbWinUsbApi.dll') {
        $src = Join-Path $ptEx "platform-tools\$f"
        if (-not (Test-Path $src)) { throw "platform-tools zip missing $f" }
        Copy-Item $src (Join-Path $AdbDir $f) -Force
    }
    Remove-Item (Join-Path $AdbDir '.gitkeep') -ErrorAction SilentlyContinue
    Log "adb staged -> $AdbDir"
}
catch {
    Warn "adb staging failed: $($_.Exception.Message)"
    if (-not (Test-Path (Join-Path $AdbDir 'adb.exe'))) {
        throw "adb not staged and no adb.exe in $AdbDir - device detection/install would be dead on clean machines."
    }
    Warn "using pre-existing adb.exe in $AdbDir."
}
finally {
    Remove-Item $ptZip -ErrorAction SilentlyContinue
    Remove-Item $ptEx -Recurse -ErrorAction SilentlyContinue
}

# =============================================================================
# 5. Tauri bundle (builds + statically links the NVENC ffmpeg via build.rs)
# =============================================================================
Log 'Building desktop Tauri bundle'
if (-not (Test-Path (Join-Path $Desktop 'node_modules'))) {
    Log 'installing desktop npm deps'
    npm --prefix $Desktop install
}
npm --prefix $Desktop run tauri build

$bundleDir = Join-Path $RepoRoot 'target\release\bundle'
if (-not (Test-Path $bundleDir)) {
    $bundleDir = Join-Path $Desktop 'src-tauri\target\release\bundle'
}
$installers = Get-ChildItem $bundleDir -Recurse -Include '*.msi', '*.exe' -ErrorAction SilentlyContinue
if ($installers) {
    Log 'Produced installers (UNSIGNED - SmartScreen will warn):'
    $installers | ForEach-Object { Write-Host "    $($_.FullName)" -ForegroundColor Green }
} else {
    Warn "no .msi/.exe found under $bundleDir"
}

Log 'Done.'
