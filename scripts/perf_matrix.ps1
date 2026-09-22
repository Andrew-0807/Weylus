# Resolution-matrix perf trial: does the WebView client's per-frame rescale cap presented fps?
#
# Tablet panel is 3000x2120. The virtual display driver only offers 144 Hz on 3000x2120 and
# 2280x1280 (every other mode in vdd_settings.xml is 60 Hz and would cap capture at 60, which
# would confound the result), so those two are the only valid conditions:
#   match : 3000x2120 -> video == panel, the client does NO rescale
#   base  : 2280x1280 -> video < panel, the client GPU-rescales every frame
# Motion source is perf_animate.html in Edge kiosk, placed on the virtual display.
#
# Usage: pwsh scripts\perf_matrix.ps1 [-Seconds 40] [-Reps 2] [-Native]
param(
    [int]$Seconds = 40,
    [int]$Reps = 2,
    [string]$Enc = "--usb-link",
    [int]$Fps = 144,
    [switch]$Native,         # run NativeStreamActivity instead of the WebView shell
    [int]$Cap = 1,           # native client only: capturable INDEX (DXGI order) of the virtual
                             # display. The WebView picks it by name; the native activity cannot.
    [switch]$Primary         # capture the primary monitor (2560x1440@165) instead of the VDD;
                             # lets the native client (which selects a capturable by index, and
                             # index 0 is the primary) run the exact same source as the WebView.
)
$ErrorActionPreference = "SilentlyContinue"
Add-Type -AssemblyName System.Windows.Forms
$adb = "E:\Apps\scoop\shims\adb.exe"
$serial = "e15a843"
$exe = "G:\projects\Weylus\target\release\weylus.exe"
$metrics = "$env:APPDATA\weylus\metrics"
$root = "G:\projects\Weylus"
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }

$conditions = if ($Primary) {
    @( @{ L = "primary-2560x1440"; W = 2560; H = 1440 } )
} else {
    @(
        @{ L = "base-2280x1280"; W = 2280; H = 1280 }
        @{ L = "match-3000x2120"; W = 3000; H = 2120 }
    )
}

function Get-MotionOrigin {
    if ($Primary) { return @(100, 100, "primary") }
    # The VDD sits to the right of the primary; take the rightmost screen's left edge + inset.
    $s = [System.Windows.Forms.Screen]::AllScreens | Sort-Object { $_.Bounds.X } | Select-Object -Last 1
    if ($s -and -not $s.Primary) { return @($s.Bounds.X + 40, $s.Bounds.Y + 40, $s.DeviceName) }
    return @(2600, 40, "FALLBACK")
}
function Get-VddMode {
    $v = Get-CimInstance Win32_VideoController | Where-Object { $_.Name -like "*Virtual Display Driver*" }
    if ($v) { "{0}x{1}@{2}" -f $v.CurrentHorizontalResolution, $v.CurrentVerticalResolution, $v.CurrentRefreshRate } else { "absent" }
}
function stat($data, $col, $fmt = "{0:N1}") {
    $v = @($data | ForEach-Object { [double]$_.$col }) | Sort-Object
    if ($v.Count -eq 0) { return "n/a" }
    "med $($fmt -f $v[[int][math]::Floor($v.Count/2)]) p5 $($fmt -f $v[[int][math]::Floor($v.Count*0.05)]) max $($fmt -f $v[-1])"
}

$results = @()
foreach ($rep in 1..$Reps) {
    foreach ($c in $conditions) {
        $label = "$($c.L)#$rep"
        Write-Output "=== [$label] starting ==="

        Get-Process weylus | Stop-Process -Force
        Get-Process msedge | Stop-Process -Force
        & $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
        & $adb -s $serial reverse tcp:1701 tcp:1701 | Out-Null
        Start-Sleep -Seconds 1
        $before = @(if (Test-Path $metrics) { (Get-ChildItem $metrics -Filter *.csv).Name })

        $argv = @('--no-gui', '--auto-start', '--web-port', '1701') + ($Enc -split '\s+' | Where-Object { $_ })
        $p = Start-Process -FilePath $exe -ArgumentList $argv -PassThru `
            -RedirectStandardError "$root\_mx.err" -RedirectStandardOutput "$root\_mx.out"
        Start-Sleep -Seconds 3

        # Client first: it is what drives the host to set the virtual display to W x H.
        if ($Native) {
            & $adb -s $serial logcat -c
            & $adb -s $serial shell am start -n com.weylus.shell/.NativeStreamActivity `
                --es url "'http://127.0.0.1:1701/'" --ei w $c.W --ei h $c.H --ei fps $Fps `
                --ei refresh $Fps --es codec h264 --ei cap $(if ($Primary) { 0 } else { $Cap }) | Out-Null
        } else {
            $cap = if ($Primary) { "DISPLAY1" } else { "DISPLAY21" }
            $q = "?perf=1&link=usb&capturable=$cap&w=$($c.W)&h=$($c.H)&fps=$Fps"
            & $adb -s $serial shell am start -n com.weylus.shell/.MainActivity `
                --es url "'http://127.0.0.1:1701/$q'" | Out-Null
        }
        Start-Sleep -Seconds 10   # let the virtual-display mode change settle before placing motion

        $vdd = Get-VddMode
        $o = Get-MotionOrigin
        Write-Output ("  vdd mode: {0}   motion -> {1} at {2},{3}" -f $vdd, $o[2], $o[0], $o[1])
        Start-Process $edge -ArgumentList '--kiosk', "file:///$($root -replace '\\','/')/scripts/perf_animate.html",
            '--edge-kiosk-type=fullscreen', '--no-first-run', "--window-position=$($o[0]),$($o[1])", '--window-size=800,600'

        Start-Sleep -Seconds $Seconds

        $log = if ($Native) { & $adb -s $serial logcat -d -s WeylusPerf } else { @() }
        & $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
        Get-Process msedge | Stop-Process -Force
        Stop-Process -Id $p.Id -Force
        Start-Sleep -Milliseconds 500

        $encoder = ((Select-String -Path "$root\_mx.err" -Pattern 'Video:.*' | Select-Object -Last 1).Line -replace '\x1b\[[0-9;]*m', '')
        $csv = Get-ChildItem $metrics -Filter *.csv | Where-Object { $before -notcontains $_.Name } |
            Sort-Object LastWriteTime | Select-Object -Last 1
        $rows = @(if ($csv) { Import-Csv $csv.FullName })
        $cli = @($rows | Where-Object { [double]$_.presented_fps -gt 0 })

        $nf = @(); foreach ($line in $log) { if ($line -match 'native_fps=([0-9]+(\.[0-9]+)?)') { $nf += [double]$Matches[1] } }
        $presented = if ($Native) {
            if ($nf.Count) { $s = $nf | Sort-Object; "med {0:N1} p5 {1:N1} max {2:N1}" -f $s[[int][math]::Floor($s.Count/2)], $s[[int][math]::Floor($s.Count*0.05)], $s[-1] } else { "NO SAMPLES" }
        } else { (stat $cli 'presented_fps') }

        $results += [pscustomobject]@{
            label     = $label
            vdd       = $vdd
            samples   = if ($Native) { $nf.Count } else { $cli.Count }
            capture   = (stat $rows 'capture_fps')
            presented = $presented
            dropped   = if ($Native) { "n/a" } else { (stat $cli 'dropped_ratio' "{0:P2}") }
            p99ms     = if ($Native) { "n/a" } else { (stat $cli 'p99_frame_ms' "{0:N1}") }
            encodeP99 = (stat $rows 'encode_ms_p99' "{0:N2}")
        }
        Write-Output ("  encoder: {0}" -f $encoder)
        $results[-1] | Format-List | Out-String | Write-Output
    }
}

Write-Output "`n===== SUMMARY ($(if($Native){'native'}else{'webview'}), ${Seconds}s each, fps req $Fps) ====="
$results | Format-Table label, vdd, samples, capture, presented, dropped, p99ms -AutoSize | Out-String -Width 240 | Write-Output
