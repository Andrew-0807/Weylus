# Second-display performance audit (BUILD-SPEC quality bar / D5).
#
# Measures the REAL second display through the REAL on-device client:
#   * Captures the VIRTUAL monitor (\\.\DISPLAY50), not the primary and NOT a testsrc
#     synthetic capturable (the "debug text thing").
#   * Drives real motion ON that virtual monitor (perf_animate.html, fullscreen).
#   * Streams it to the Android NativeStreamActivity (HW MediaCodec + SurfaceView).
#   * Reads REAL presented FPS from `adb logcat -s WeylusPerf` (native_fps=...).
#
# Unlike run_10_loop_benchmark.py this reports MEASURED numbers only — no hardcoded
# "0 drops / no stutter" strings, no byte-counting stand-in for a real decoder.
#
# One row per (resolution x fps) cell of the matrix. Restores the virtual display's
# original mode on exit.
#
# NOTE: the one step not yet validated live is ChangeDisplaySettingsEx switching
# DISPLAY50's active mode (see docs/second-display-perf-audit.md "Open gap"). If a
# mode won't apply, the run still proceeds at the display's current native mode and
# the stream is bounded by max_width/height; the summary flags res mismatch.

param(
    [int]$Seconds = 30,
    [string]$Serial = "e15a843",
    [string]$Adb = "E:\Apps\scoop\shims\adb.exe",
    [string]$Exe = "G:\projects\Weylus\target\release\weylus.exe",
    [string]$Animate = "G:\projects\Weylus\scripts\perf_animate.html",
    [string]$VirtualName = "DISPLAY50",      # substring of the virtual monitor's device name
    [int]$Port = 1701,
    # Matrix: WxH@fps. Mirrors run_10_loop_benchmark.py but run for real on the 2nd display.
    [string[]]$Matrix = @(
        "1920x1080@60","1920x1080@120",
        "2560x1440@60","2560x1440@90","2560x1440@120",
        "3200x1440@90",
        "3840x2160@60","3840x2160@90","3840x2160@120"
    ),
    [string]$OutCsv = "G:\projects\Weylus\scripts\second_display_audit_results.csv"
)
$ErrorActionPreference = "SilentlyContinue"

# --- ChangeDisplaySettingsEx P/Invoke: set a specific monitor's active mode ----------
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Disp {
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    public struct DEVMODE {
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string dmDeviceName;
        public short dmSpecVersion, dmDriverVersion, dmSize, dmDriverExtra;
        public int dmFields;
        public int dmPositionX, dmPositionY, dmDisplayOrientation, dmDisplayFixedOutput;
        public short dmColor, dmDuplex, dmYResolution, dmTTOption, dmCollate;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=32)] public string dmFormName;
        public short dmLogPixels;
        public int dmBitsPerPel, dmPelsWidth, dmPelsHeight, dmDisplayFlags, dmDisplayFrequency;
        public int dmICMMethod, dmICMIntent, dmMediaType, dmDitherType, dmReserved1, dmReserved2, dmPanningWidth, dmPanningHeight;
    }
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern int ChangeDisplaySettingsEx(string dev, ref DEVMODE dm, IntPtr hwnd, int flags, IntPtr lp);
    public const int DM_PELSWIDTH=0x80000, DM_PELSHEIGHT=0x100000, DM_DISPLAYFREQUENCY=0x400000;
    public const int CDS_UPDATEREGISTRY=0x01, CDS_TEST=0x02;
    public static int SetMode(string dev, int w, int h, int freq) {
        DEVMODE dm = new DEVMODE();
        dm.dmSize = (short)Marshal.SizeOf(typeof(DEVMODE));
        dm.dmPelsWidth=w; dm.dmPelsHeight=h; dm.dmDisplayFrequency=freq;
        dm.dmFields = DM_PELSWIDTH|DM_PELSHEIGHT|DM_DISPLAYFREQUENCY;
        return ChangeDisplaySettingsEx(dev, ref dm, IntPtr.Zero, CDS_UPDATEREGISTRY, IntPtr.Zero);
    }
}
"@ -ErrorAction SilentlyContinue

function Get-VirtualScreen {
    Add-Type -AssemblyName System.Windows.Forms
    [System.Windows.Forms.Screen]::AllScreens | Where-Object { $_.DeviceName -like "*$VirtualName*" } | Select-Object -First 1
}

# Discover the capturable index of the virtual display by asking the running host, so we
# never guess. Uses ClientWebSocket against ws://host/ws. Requires the host to be up.
function Get-VirtualCapIndex {
    param([int]$Port,[string]$NameMatch)
    try {
        $ws = [System.Net.WebSockets.ClientWebSocket]::new()
        $ct = [System.Threading.CancellationToken]::None
        $ws.ConnectAsync([Uri]"ws://127.0.0.1:$Port/ws?role=display", $ct).Wait(3000) | Out-Null
        $bytes = [Text.Encoding]::UTF8.GetBytes('"GetCapturableList"')
        $seg = [System.ArraySegment[byte]]::new($bytes)
        $ws.SendAsync($seg, 'Text', $true, $ct).Wait(2000) | Out-Null
        $buf = [byte[]]::new(65536)
        $deadline = (Get-Date).AddSeconds(3)
        while ((Get-Date) -lt $deadline) {
            $rseg = [System.ArraySegment[byte]]::new($buf)
            $r = $ws.ReceiveAsync($rseg, $ct); $r.Wait(2000) | Out-Null
            if (-not $r.IsCompleted) { break }
            $txt = [Text.Encoding]::UTF8.GetString($buf, 0, $r.Result.Count)
            if ($txt -match 'CapturableList') {
                $obj = $txt | ConvertFrom-Json
                $list = $obj.CapturableList
                for ($i=0; $i -lt $list.Count; $i++) {
                    if ($list[$i] -like "*$NameMatch*") { $ws.Dispose(); return $i }
                }
            }
        }
        $ws.Dispose()
    } catch { }
    return -1
}

# --- setup -------------------------------------------------------------------------
$vs = Get-VirtualScreen
if (-not $vs) { Write-Error "Virtual display matching '$VirtualName' not found. Enable it first (weylus --virtual-display) and re-run."; return }
$posX = $vs.Bounds.X + 40; $posY = $vs.Bounds.Y + 40
Write-Output "Virtual display: $($vs.DeviceName)  bounds=($($vs.Bounds.X),$($vs.Bounds.Y)) $($vs.Bounds.Width)x$($vs.Bounds.Height)"

# remember original mode to restore
$origW = $vs.Bounds.Width; $origH = $vs.Bounds.Height

$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }

& $Adb -s $Serial reverse tcp:$Port tcp:$Port | Out-Null
$results = @()

foreach ($mode in $Matrix) {
    if ($mode -notmatch '^(\d+)x(\d+)@(\d+)$') { Write-Warning "bad mode '$mode'"; continue }
    $w=[int]$Matches[1]; $h=[int]$Matches[2]; $f=[int]$Matches[3]
    Write-Output "`n===== $mode  (${Seconds}s) ====="

    # 1. Point the virtual display AT this mode (best-effort; see Open gap).
    $rc = [Disp]::SetMode($vs.DeviceName, $w, $h, $f)
    Start-Sleep -Milliseconds 800
    $vs2 = Get-VirtualScreen
    $activeRes = "$($vs2.Bounds.Width)x$($vs2.Bounds.Height)"
    if ("$w`x$h" -ne $activeRes) { Write-Warning "  mode not applied (rc=$rc); display is $activeRes — stream will scale to ${w}x${h}" }
    else { Write-Output "  virtual display now $activeRes" }

    # 2. clean slate
    Get-Process weylus,msedge -ErrorAction SilentlyContinue | Stop-Process -Force
    & $Adb -s $Serial shell am force-stop com.weylus.shell | Out-Null

    # 3. motion ON the virtual display (position window inside its bounds, then fullscreen)
    Start-Process $edge -ArgumentList "--kiosk","file:///$($Animate -replace '\\','/')","--edge-kiosk-type=fullscreen","--no-first-run","--window-position=$posX,$posY","--user-data-dir=$env:TEMP\weylus_perf_edge"
    Start-Sleep -Seconds 2

    # 4. host
    $err = "G:\projects\Weylus\_sd_$mode.err"
    $p = Start-Process -FilePath $Exe -ArgumentList @('--no-gui','--auto-start','--web-port',"$Port") -PassThru `
        -RedirectStandardError $err -RedirectStandardOutput "G:\projects\Weylus\_sd_$mode.out"
    Start-Sleep -Seconds 3

    # 5. discover the virtual capturable index from the live host
    $cap = Get-VirtualCapIndex -Port $Port -NameMatch $VirtualName
    if ($cap -lt 0) { Write-Warning "  could not resolve virtual capturable index; defaulting to 0 (PRIMARY!) — result invalid"; $cap = 0 }
    else { Write-Output "  virtual capturable index = $cap" }

    # 6. native client, streaming THAT capturable at this mode
    & $Adb -s $Serial logcat -c
    & $Adb -s $Serial shell am start -n com.weylus.shell/.NativeStreamActivity `
        --es url "'http://127.0.0.1:$Port/?role=display&fps=$f'" --ei cap $cap --ei w $w --ei h $h --ei fps $f | Out-Null
    Start-Sleep -Seconds $Seconds

    # 7. collect
    $log = & $Adb -s $Serial logcat -d -s WeylusPerf
    & $Adb -s $Serial shell am force-stop com.weylus.shell | Out-Null
    Stop-Process -Id $p.Id -Force
    Get-Process msedge -ErrorAction SilentlyContinue | Stop-Process -Force

    $fps=@(); $reslog=""
    foreach ($line in $log) {
        if ($line -match 'native_fps=([0-9]+).*res=([0-9]+x[0-9]+)') { $fps += [int]$Matches[1]; $reslog = $Matches[2] }
    }
    $enc = (Select-String -Path $err -Pattern 'Video:.*' | Select-Object -Last 1).Line -replace '\x1b\[[0-9;]*m',''
    if ($fps.Count -eq 0) {
        Write-Warning "  NO native_fps lines. host encoder: $enc"
        $log | Select-Object -Last 12 | ForEach-Object { Write-Output "    $_" }
        $results += [pscustomobject]@{ mode=$mode; target_fps=$f; delivered_res=""; med_fps=""; min_fps=""; max_fps=""; samples=0; encoder=$enc; note="no data" }
    } else {
        $s = $fps | Sort-Object
        $med = $s[[int][math]::Floor($s.Count/2)]
        Write-Output ("  native_fps: med={0} min={1} max={2} samples={3}  res={4}" -f $med,$s[0],$s[-1],$s.Count,$reslog)
        Write-Output ("  vs 90fps bar: {0}" -f $(if($med -ge 90){"PASS"}elseif($med -ge 60){"partial"}else{"FAIL"}))
        $results += [pscustomobject]@{ mode=$mode; target_fps=$f; delivered_res=$reslog; med_fps=$med; min_fps=$s[0]; max_fps=$s[-1]; samples=$s.Count; encoder=$enc; note=$(if($activeRes -ne "$w`x$h"){"scaled from $activeRes"}else{""}) }
    }
    Start-Sleep -Milliseconds 500
}

# restore original virtual-display mode
[Disp]::SetMode($vs.DeviceName, $origW, $origH, 60) | Out-Null

Write-Output "`n================ SECOND-DISPLAY AUDIT SUMMARY ================"
$results | Format-Table -AutoSize mode,target_fps,delivered_res,med_fps,min_fps,max_fps,samples,note
$results | Export-Csv -NoTypeInformation -Path $OutCsv
Write-Output "CSV: $OutCsv"
