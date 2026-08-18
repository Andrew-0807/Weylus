# Native-decode perf trial: launch host + NativeStreamActivity, sample rendered FPS from logcat.
# Compares the native MediaCodec+SurfaceView path against the WebView's ~30fps ceiling.
param(
    [string]$Enc = "--usb-link",
    [string]$Query = "?role=drawing&fps=90",
    [int]$Seconds = 40,
    [string]$Activity = "com.weylus.shell/.NativeStreamActivity",
    [string]$Label = "native"
)
$ErrorActionPreference = "SilentlyContinue"
$adb = "E:\Apps\scoop\shims\adb.exe"
$serial = "e15a843"
$exe = "G:\projects\Weylus\target\release\weylus.exe"

# motion source on the primary display
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe" }
Get-Process weylus | Stop-Process -Force
Get-Process msedge | Stop-Process -Force
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
& $adb -s $serial reverse tcp:1701 tcp:1701 | Out-Null
Start-Process $edge -ArgumentList '--kiosk','file:///G:/projects/Weylus/scripts/perf_animate.html','--edge-kiosk-type=fullscreen','--no-first-run'
Start-Sleep -Seconds 2

# host
$argv = @('--no-gui','--auto-start','--web-port','1701') + ($Enc -split '\s+' | Where-Object { $_ })
$p = Start-Process -FilePath $exe -ArgumentList $argv -PassThru `
    -RedirectStandardError "G:\projects\Weylus\_native_$Label.err" -RedirectStandardOutput "G:\projects\Weylus\_native_$Label.out"
Start-Sleep -Seconds 3

# native client
& $adb -s $serial logcat -c
& $adb -s $serial shell am start -n $Activity --es url "'http://127.0.0.1:1701/$Query'" | Out-Null
Start-Sleep -Seconds $Seconds

# collect
$log = & $adb -s $serial logcat -d -s WeylusPerf
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
Stop-Process -Id $p.Id -Force
Get-Process msedge | Stop-Process -Force

Write-Output "===== [native $Label] enc='$Enc' query='$Query' ${Seconds}s ====="
$encoder = (Select-String -Path "G:\projects\Weylus\_native_$Label.err" -Pattern 'Video:.*' | Select-Object -Last 1).Line -replace '\x1b\[[0-9;]*m',''
Write-Output "host encoder: $encoder"
$fps = @()
foreach ($line in $log) {
    if ($line -match 'native_fps=([0-9]+(\.[0-9]+)?)') { $fps += [double]$Matches[1] }
}
if ($fps.Count -eq 0) {
    Write-Output "NO native_fps lines in logcat. Raw WeylusPerf tail:"
    $log | Select-Object -Last 20 | ForEach-Object { Write-Output "  $_" }
} else {
    $sorted = $fps | Sort-Object
    $med = $sorted[[int][math]::Floor($sorted.Count/2)]
    $avg = ($fps | Measure-Object -Average).Average
    Write-Output ("native rendered fps: samples={0}  med={1:N1}  min={2:N1}  max={3:N1}  avg={4:N1}" -f $fps.Count,$med,$sorted[0],$sorted[-1],$avg)
    Write-Output ("  vs WebView ceiling ~30fps  =>  {0}" -f $(if($med -ge 60){"WIN (>=60)"}elseif($med -ge 45){"strong"}elseif($med -gt 33){"beats webview"}else{"no better"}))
    $log | Where-Object { $_ -match 'native_fps' } | Select-Object -Last 4 | ForEach-Object { Write-Output "  $_" }
}