# Install the Weylus virtual display driver

Install and verify the signed MTT VDD Indirect Display Driver on Windows so Weylus can create and control a virtual second monitor.

## Prerequisites

- Windows 10 or Windows 11
- Administrator privileges (for `pnputil` and `icacls`)
- Internet access to download the driver release from GitHub

## Steps

Run these steps in order in PowerShell:

1. Check whether the driver device already exists:

```powershell
pnputil /enum-devices /deviceid Root\MttVDD
```

If this outputs a `Root\MttVDD` device with status `Started` and `C:\VirtualDisplayDriver\vdd_settings.xml` already exists, skip to step 5.

2. Check for the Microsoft Visual C++ Redistributable (required by `MttVDD.dll`) and install it if missing:

```powershell
winget list --id Microsoft.VCRedist.2015+.x64
```

If it is not listed, install it:

```powershell
winget install --id Microsoft.VCRedist.2015+.x64 --silent --accept-package-agreements --accept-source-agreements
```

3. Download and verify the pinned MTT VDD `25.7.23` driver package:

```powershell
$zip = "$env:TEMP\vdd-25.7.23.zip"
$dir = "$env:TEMP\vdd-25.7.23"
$url = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/25.7.23/VirtualDisplayDriver-x86.Driver.Only.zip"
$expected = "E24210692B442B39AF763536330CE78B423F19342B7A7792C26DE3944E418B3A"

Invoke-WebRequest -Uri $url -OutFile $zip -UseBasicParsing
$actual = (Get-FileHash $zip -Algorithm SHA256).Hash
if ($actual -ne $expected) { throw "SHA256 mismatch: expected $expected, got $actual" }
if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
Expand-Archive -Path $zip -DestinationPath $dir -Force
```

4. Stage `C:\VirtualDisplayDriver\vdd_settings.xml`, grant non-elevated Weylus write access to that folder, and install the driver in an elevated PowerShell session:

```powershell
$inf = Get-ChildItem "$env:TEMP\vdd-25.7.23" -Recurse -Filter "MttVDD.inf" | Select-Object -First 1
if (-not $inf) { throw "MttVDD.inf not found in extracted archive." }

$vddDir = "C:\VirtualDisplayDriver"
New-Item -ItemType Directory -Force -Path $vddDir | Out-Null
$xml = Join-Path $inf.DirectoryName "vdd_settings.xml"
if ((Test-Path $xml) -and -not (Test-Path "$vddDir\vdd_settings.xml")) {
    Copy-Item $xml "$vddDir\vdd_settings.xml" -Force
}
icacls $vddDir /grant "*S-1-5-11:(OI)(CI)M" | Out-Null
pnputil /add-driver $inf.FullName /install
```

5. Verify the installation:

```powershell
pnputil /enum-devices /deviceid Root\MttVDD
Test-Path "C:\VirtualDisplayDriver\vdd_settings.xml"
```

Confirm both of the following:
- `pnputil` reports a `Root\MttVDD` device.
- `C:\VirtualDisplayDriver\vdd_settings.xml` returns `True`.

## Fallback if no device node appears

If `pnputil /enum-devices /deviceid Root\MttVDD` returns no devices after step 4, `pnputil` added the driver to the store without creating the root device node. To finish setup:

1. Download and run the full installer from `https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/25.7.23`.
2. Re-apply folder permissions so non-elevated Weylus can update resolutions:

```powershell
icacls "C:\VirtualDisplayDriver" /grant "*S-1-5-11:(OI)(CI)M"
```

3. Re-run step 5 to confirm `Root\MttVDD` is present.
