# Glass-to-glass latency, automated (no camera).
#
# `scripts/latency_clock.html` bakes the HOST wall clock into the top of every frame as a 26-column
# binary strip. We screencap the TABLET, decode the strip to get "which host millisecond is this
# frame", and subtract it from the host time of the capture.
#
# Getting the host time of the capture is the whole problem. A plain `adb shell` costs ~215ms of
# process spawn, which is larger than the latency being measured, so this keeps ONE adb shell open
# and drives it over stdin:
#   1. clock offset: `date +%s%3N` round-trips, keep the minimum-RTT sample (NTP style)
#   2. grab cost:    `screencap /dev/null` = framebuffer grab with no PNG encode
#   3. per sample:   `date; screencap -p <file>; date` -> the grab sits at D0 + grab_cost
#
# Caveats, both identical across client conditions so the WebView-vs-native delta is unaffected:
#   - reads the framebuffer, not the panel, so it excludes scanout on both ends (~7ms each @144Hz)
#   - clock offset is good to about half the minimum RTT
#
# Usage: pwsh scripts\latency_measure.ps1 -Client native|webview [-N 30]
param(
    [ValidateSet('native', 'webview')][string]$Client = 'native',
    [int]$N = 30,
    [int]$Cap = 2,            # capturable index of the dedicated virtual display (display 3)
    [int]$Fps = 144,
    [switch]$KeepPngs,
    # Calibration mode: show the SAME clock page rendered LOCALLY on the tablet (no Weylus, no
    # video path) and measure how long after `screencap` starts the framebuffer is actually
    # sampled. That offset is the unknown in the normal run: screencap's PNG encode takes ~1s, so
    # anchoring on the call's start under-reads latency by however deep into the call the grab
    # sits. Result is reported as GRAB OFFSET and is added to the floor of a normal run.
    [switch]$Calibrate,
    [int]$GrabOffset = 0     # apply a previously measured calibration to a normal run
)
$ErrorActionPreference = "Stop"
$adb = "E:\Apps\scoop\shims\adb.exe"
$serial = "e15a843"
$exe = "G:\projects\Weylus\target\release\weylus.exe"
$root = "G:\projects\Weylus"
$work = Join-Path $env:TEMP "weylus-latency-$Client"
$dev = "/data/local/tmp/lat.png"
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory $work | Out-Null
function Now { [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() }

$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }

# ── bring up host + client + motion ──────────────────────────────────────────────────────────
Get-Process weylus, msedge -ErrorAction SilentlyContinue | Stop-Process -Force
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
Start-Sleep -Seconds 1

$py = $null
if ($Calibrate) {
    # No Weylus at all: the tablet's own WebView renders the clock page, so the only latency
    # between the timestamp being generated and it being in the framebuffer is local compositing.
    & $adb -s $serial reverse tcp:1702 tcp:1702 | Out-Null
    $py = Start-Process python -ArgumentList '-m', 'http.server', '1702' -WorkingDirectory "$root\scripts" `
        -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 2
    & $adb -s $serial shell am start -n com.weylus.shell/.MainActivity `
        --es url "'http://127.0.0.1:1702/latency_clock.html'" | Out-Null
    Start-Sleep -Seconds 10
}

$p = $null
if (-not $Calibrate) {
& $adb -s $serial reverse tcp:1701 tcp:1701 | Out-Null
$p = Start-Process $exe -ArgumentList '--no-gui', '--auto-start', '--web-port', '1701', '--usb-link' `
    -PassThru -RedirectStandardError "$work\host.err" -RedirectStandardOutput "$work\host.out"
Start-Sleep -Seconds 3

if ($Client -eq 'native') {
    & $adb -s $serial shell am start -n com.weylus.shell/.NativeStreamActivity `
        --es url "'http://127.0.0.1:1701/'" --ei fps $Fps --es codec h264 --ei cap $Cap | Out-Null
} else {
    & $adb -s $serial shell am start -n com.weylus.shell/.MainActivity `
        --es url "'http://127.0.0.1:1701/?perf=1&link=usb&capturable=DISPLAY21&w=3000&h=2120&fps=$Fps'" | Out-Null
}
Start-Sleep -Seconds 8
Start-Process $edge -ArgumentList '--kiosk', "file:///$($root -replace '\\','/')/scripts/latency_clock.html",
    '--edge-kiosk-type=fullscreen', '--no-first-run', '--window-position=2600,40', '--window-size=800,600'
Start-Sleep -Seconds 8
}

# ── persistent adb shell ─────────────────────────────────────────────────────────────────────
$psi = [System.Diagnostics.ProcessStartInfo]::new($adb, "-s $serial shell")
$psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true
$psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
$sh = [System.Diagnostics.Process]::Start($psi)
function Send-Cmd([string]$cmd) {
    $sh.StandardInput.WriteLine("$cmd; echo EOC"); $sh.StandardInput.Flush()
    $out = @()
    while ($true) { $l = $sh.StandardOutput.ReadLine(); if ($null -eq $l -or $l.Trim() -eq 'EOC') { break }; if ($l.Trim()) { $out += $l.Trim() } }
    # the interactive shell echoes the command back, so keep only the numeric replies
    @($out | Where-Object { $_ -match '^\d+$' })
}
Send-Cmd "true" | Out-Null   # warm up, swallow any shell banner

# 1. clock offset, minimum-RTT sample
$best = $null
foreach ($i in 1..25) {
    # @() around the call matters: a single returned line unrolls to a string, and [0] on a
    # string is its first character, which silently produced a garbage offset.
    $a = Now; $d = [long](@(Send-Cmd "date +%s%3N")[0]); $b = Now
    if ($null -eq $best -or ($b - $a) -lt $best.rtt) { $best = @{ rtt = $b - $a; off = $d - [math]::Round(($a + $b) / 2) } }
}
# `date` is a process spawn (~28ms on this device), so the reply is stamped that much AFTER the
# shell received the line, which inflates the naive offset by the same amount. Measure the spawn
# cost as the gap between two consecutive dates in one command and subtract it.
$spawn = foreach ($i in 1..10) { $r = @(Send-Cmd "date +%s%3N; date +%s%3N"); [long]$r[1] - [long]$r[0] }
$spawnMed = ($spawn | Sort-Object)[[int][math]::Floor($spawn.Count / 2)]

# device_clock = host_clock + offset. In calibration the clock in the picture is the DEVICE's own,
# so no conversion applies (and the spawn bias cancels: calibration and measurement anchor on the
# same `date; screencap` command shape).
$offset = if ($Calibrate) { 0 } else { $best.off - $spawnMed }

# 2. framebuffer grab cost with no PNG encode
$grab = foreach ($i in 1..10) {
    $r = Send-Cmd "date +%s%3N; screencap > /dev/null; date +%s%3N"
    [long]$r[1] - [long]$r[0]
}
$grabCost = ($grab | Sort-Object)[[int][math]::Floor($grab.Count / 2)]

# 3. samples
$samples = foreach ($i in 1..$N) {
    $r = Send-Cmd "date +%s%3N; screencap -p $dev; date +%s%3N"
    $png = "$work\s$i.png"
    & $adb -s $serial pull $dev $png 2>&1 | Out-Null
    [pscustomobject]@{ png = $png; d0 = [long]$r[0]; d1 = [long]$r[1] }
}

$sh.StandardInput.WriteLine("exit"); $sh.WaitForExit(3000) | Out-Null
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
Get-Process msedge -ErrorAction SilentlyContinue | Stop-Process -Force
if ($p) { Stop-Process -Id $p.Id -Force }
if ($py) { Stop-Process -Id $py.Id -Force }

# ── decode the strip, in parallel ────────────────────────────────────────────────────────────
$decoded = $samples | ForEach-Object -ThrottleLimit 8 -Parallel {
    Add-Type -AssemblyName System.Drawing
    $s = $_; $offset = $using:offset; $grabCost = $using:grabCost
    try {
        $bmp = [System.Drawing.Bitmap]::FromFile($s.png)
        $w = $bmp.Width; $h = $bmp.Height
        # The strip is at the top of the VIDEO, which is not the top of the screen when the client
        # letterboxes. Scan down for the row where the two sync columns read white-then-black.
        $bits = $null
        foreach ($y in 0..[int]($h * 0.30)) {
            if ($y % 4) { continue }
            $b = @()
            for ($c = 0; $c -lt 26; $c++) {
                $px = $bmp.GetPixel([int](($c + 0.5) * $w / 26), $y)
                $b += [int]((0.299 * $px.R + 0.587 * $px.G + 0.114 * $px.B) -gt 128)
            }
            if ($b[0] -eq 1 -and $b[1] -eq 0) { $bits = $b; break }
        }
        $bmp.Dispose()
        if ($null -eq $bits) { return [pscustomobject]@{ ok = $false; why = 'sync' } }
        $t = 0; for ($i = 2; $i -lt 26; $i++) { $t = ($t -shl 1) -bor $bits[$i] }
        # The framebuffer grab happens somewhere inside the screencap call. Anchor on its start
        # (device clock -> host clock) for the floor, and add the measured grab cost for the
        # ceiling; the true value is between. Both anchors are identical across client conditions.
        $lo = ((((($s.d0 - $offset) - $t) % 0x1000000) + 0x1000000) % 0x1000000)
        if ($lo -gt 0x800000) { $lo -= 0x1000000 }      # signed wrap
        [pscustomobject]@{ ok = $true; lat = $lo; latHi = $lo + $grabCost; span = $s.d1 - $s.d0 }
    } catch { [pscustomobject]@{ ok = $false; why = "$_" } }
}

$good = @($decoded | Where-Object { $_.ok -and $_.lat -gt -2000 -and $_.lat -lt 5000 })
if (-not $KeepPngs) { Remove-Item "$work\*.png" -Force -ErrorAction SilentlyContinue }
function q($v, $p) { $s = @($v) | Sort-Object; if (-not $s.Count) { return [double]::NaN }; $s[[int][math]::Floor(($s.Count - 1) * $p)] }

$lat = @($good | ForEach-Object { $_.lat })
Write-Output "===== glass-to-glass ($Client), $N attempts, $($good.Count) decoded ====="
Write-Output ("  clock offset {0} ms (min RTT {1}, date spawn {2})   grab cost {3} ms   screencap span med {4} ms" -f `
        $offset, $best.rtt, $spawnMed, $grabCost, (q @($good | ForEach-Object { $_.span }) 0.5))
if ($Calibrate) {
    # lat = d0 - t_device. The frame in the picture was drawn at t, the grab happened at
    # t + local_render_latency, so the grab sits (-lat + local) ms after the call started.
    $x = @($lat | ForEach-Object { -$_ })
    Write-Output ("  GRAB OFFSET: p5 {0}  med {1}  p95 {2} ms after screencap starts" -f (q $x 0.05), (q $x 0.5), (q $x 0.95))
    Write-Output ("  (excludes the tablet's own render latency, roughly one frame, so the true")
    Write-Output ("   offset is a few ms larger. Pass -GrabOffset {0} to a normal run.)" -f (q $x 0.5))
} else {
    $adj = @($lat | ForEach-Object { $_ + $GrabOffset })
    Write-Output ("  latency (grab offset {0} ms applied): p5 {1}  med {2}  p95 {3} ms" -f `
            $GrabOffset, (q $adj 0.05), (q $adj 0.5), (q $adj 0.95))
    if (-not $GrabOffset) { Write-Output "  NOTE: no -GrabOffset given, so this is the raw floor and reads low. Run -Calibrate first." }
}
if ($decoded | Where-Object { -not $_.ok }) {
    Write-Output ("  rejected: {0}" -f (($decoded | Where-Object { -not $_.ok } | Group-Object why | ForEach-Object { "$($_.Name) x$($_.Count)" }) -join ', '))
}
