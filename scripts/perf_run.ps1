# BUILD-SPEC perf harness: run one measure trial and summarize its metrics CSV.
# One weylus launch = one session CSV; compare runs by diffing summaries.
param(
    [string]$Enc = "--try-nvenc --usb-link",              # weylus encoder args (space-separated)
    [string]$Query = "?role=drawing&perf=1&link=usb&fps=90",
    [int]$Seconds = 45,
    [string]$Label = "run"
)
$ErrorActionPreference = "SilentlyContinue"
$adb = "E:\Apps\scoop\shims\adb.exe"
$serial = "e15a843"
$exe = "G:\projects\Weylus\target\release\weylus.exe"
$metrics = "$env:APPDATA\weylus\metrics"

# clean slate
Get-Process weylus | Stop-Process -Force
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
& $adb -s $serial reverse tcp:1701 tcp:1701 | Out-Null
$before = @(if (Test-Path $metrics) { (Get-ChildItem $metrics -Filter *.csv).Name })

# launch server
$argv = @('--no-gui','--auto-start','--web-port','1701') + ($Enc -split '\s+')
$p = Start-Process -FilePath $exe -ArgumentList $argv -PassThru `
    -RedirectStandardError "G:\projects\Weylus\_run_$Label.err" -RedirectStandardOutput "G:\projects\Weylus\_run_$Label.out"
Start-Sleep -Seconds 3

# launch client (WebView shell carries #7 game-mode/high-refresh flags)
# single-quote the URL so the DEVICE shell treats '&' literally (else it backgrounds & truncates the query)
& $adb -s $serial shell am start -n com.weylus.shell/.MainActivity --es url "'http://127.0.0.1:1701/$Query'" | Out-Null
Start-Sleep -Seconds $Seconds

# stop
& $adb -s $serial shell am force-stop com.weylus.shell | Out-Null
Start-Sleep -Milliseconds 500
Stop-Process -Id $p.Id -Force

# locate this run's CSV
$after = Get-ChildItem $metrics -Filter *.csv
$csv = ($after | Where-Object { $before -notcontains $_.Name } | Sort-Object LastWriteTime | Select-Object -Last 1)
if (-not $csv) { $csv = $after | Sort-Object LastWriteTime | Select-Object -Last 1 }

# encoder actually selected
$encoder = (Select-String -Path "G:\projects\Weylus\_run_$Label.err" -Pattern 'Video:.*' | Select-Object -Last 1).Line
Write-Output "===== [$Label]  enc='$Enc'  query='$Query'  ${Seconds}s ====="
Write-Output "encoder: $encoder"
if (-not $csv) { Write-Output "NO CSV PRODUCED (instrumentation feature off? client perf=1 missing?)"; return }
Write-Output "csv: $($csv.Name)"

$rows = @(Import-Csv $csv.FullName)
$cli  = @($rows | Where-Object { [double]$_.presented_fps -gt 0 })
Write-Output ("rows: {0} total, {1} with client data" -f $rows.Count, $cli.Count)
function stat($data,$col,$fmt="{0:N1}") {
    $v = @($data | ForEach-Object { [double]$_.$col }) | Sort-Object
    if ($v.Count -eq 0) { return "n/a" }
    $med = $v[[int][math]::Floor($v.Count/2)]
    "{0}=med $($fmt -f $med) min $($fmt -f $v[0]) max $($fmt -f $v[-1])" -f $col
}
if ($cli.Count) {
    Write-Output ("  presented_fps : " + (stat $cli 'presented_fps'))
    Write-Output ("  p99_frame_ms  : " + (stat $cli 'p99_frame_ms'))
    Write-Output ("  dropped_ratio : " + (stat $cli 'dropped_ratio' "{0:P2}"))
    Write-Output ("  e2e_latency_ms: " + (stat $cli 'e2e_latency_ms'))
    Write-Output ("  mse_buffer_s  : " + (stat $cli 'mse_buffer_s' "{0:N3}"))
}
Write-Output ("  capture_fps   : " + (stat $rows 'capture_fps'))
Write-Output ("  encode_ms_p99 : " + (stat $rows 'encode_ms_p99' "{0:N2}"))
Write-Output ("  queue_depth   : " + (stat $rows 'queue_depth'))
$bpf = @($rows | ForEach-Object { [double]$_.bytes_per_frame }) | Sort-Object
if ($bpf.Count) {
    $medbpf = $bpf[[int][math]::Floor($bpf.Count/2)]
    $medfps = if ($cli.Count) { (@($cli | ForEach-Object {[double]$_.presented_fps}) | Measure-Object -Average).Average } else { 90 }
    Write-Output ("  bytes/frame   : med {0:N0}  => ~{1:N1} Mbps @ {2:N0}fps" -f $medbpf, ($medbpf*$medfps*8/1e6), $medfps)
}
# pass criteria (BUILD-SPEC): >=90 presented, p99<=13ms, dropped<1%
if ($cli.Count) {
    $pfps = (@($cli | ForEach-Object {[double]$_.presented_fps}) | Measure-Object -Average).Average
    $pp99 = (@($cli | ForEach-Object {[double]$_.p99_frame_ms}) | Sort-Object)[[int][math]::Floor($cli.Count/2)]
    $pdrop = (@($cli | ForEach-Object {[double]$_.dropped_ratio}) | Measure-Object -Maximum).Maximum
    Write-Output ("  PASS? fps>=90:{0}  p99<=13:{1}  drop<1%:{2}" -f ($pfps -ge 90), ($pp99 -le 13), ($pdrop -lt 0.01))
}
