# Windows x64 OpenWA Zero-Setup Staging Script
# Run on a Windows x64 machine (cannot produce Windows native Node addons on macOS).
# Leaves ..\OpenWA untouched; builds into native\build\openwa-bundle\windows-x64.

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path "$PSScriptRoot\..\.."
$OpenWaSrc = Join-Path $RepoRoot "OpenWA"
$Stage = Join-Path $PSScriptRoot "..\build\openwa-stage-win"
$Bundle = Join-Path $PSScriptRoot "..\build\openwa-bundle\windows-x64"

$NodeVer = "v22.24.0"
$PyTag = "20261215"
$PyFile = "cpython-3.12.16+$PyTag-x86_64-pc-windows-msvc-install_only_stripped.tar.gz"

New-Item -ItemType Directory -Force -Path $Stage, $Bundle | Out-Null

# 1) Download & extract Node 22 LTS win-x64
$NodeZip = Join-Path $Stage "node-$NodeVer-win-x64.zip"
if (!(Test-Path $NodeZip)) {
    Invoke-WebRequest -Uri "https://nodejs.org/dist/$NodeVer/node-$NodeVer-win-x64.zip" -OutFile $NodeZip
}
$ShaLine = (Invoke-WebRequest -Uri "https://nodejs.org/dist/$NodeVer/SHASUMS256.txt").Content -split "`n" | Where-Object { $_ -match "node-$NodeVer-win-x64\.zip$" }
$Expected = ($ShaLine -split "\s+")[0].Trim()
$Actual = (Get-FileHash -Algorithm SHA256 $NodeZip).Hash.ToLower()
if ($Expected -ne $Actual) { throw "Node SHA-256 mismatch: expected $Expected got $Actual" }
Remove-Item -Recurse -Force (Join-Path $Bundle "node") -ErrorAction SilentlyContinue
Expand-Archive -Path $NodeZip -DestinationPath $Stage -Force
Move-Item (Join-Path $Stage "node-$NodeVer-win-x64") (Join-Path $Bundle "node")

# 2) Download & extract standalone Python 3.12 win-x64
$PyTar = Join-Path $Stage $PyFile
if (!(Test-Path $PyTar)) {
    Invoke-WebRequest -Uri "https://github.com/astral-sh/python-build-standalone/releases/download/$PyTag/$PyFile" -OutFile $PyTar
}
Remove-Item -Recurse -Force (Join-Path $Bundle "python") -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path (Join-Path $Bundle "python") | Out-Null
tar -xzf $PyTar -C (Join-Path $Bundle "python") --strip-components=1

# 3) Copy unmodified OpenWA into staging & build with PUPPETEER_SKIP_DOWNLOAD=true
$SrcCopy = Join-Path $Stage "openwa-src"
Remove-Item -Recurse -Force $SrcCopy -ErrorAction SilentlyContinue
robocopy $OpenWaSrc $SrcCopy /E /XD .git node_modules dist data | Out-Null
$env:PATH = "$(Join-Path $Bundle 'node');$env:PATH"
$env:PUPPETEER_SKIP_DOWNLOAD = "true"
Push-Location $SrcCopy
npm ci --no-audit --no-fund
npm run build
npm --prefix dashboard ci --no-audit --no-fund
npm --prefix dashboard run build
npm prune --omit=dev --no-audit --no-fund
Pop-Location

# 4) Assemble bundle alongside BHOJANTRA.Windows.exe
New-Item -ItemType Directory -Force -Path "$Bundle\openwa\dashboard", "$Bundle\python-client" | Out-Null
Copy-Item -Recurse -Force "$SrcCopy\dist" "$Bundle\openwa\dist"
Copy-Item -Recurse -Force "$SrcCopy\node_modules" "$Bundle\openwa\node_modules"
Copy-Item -Recurse -Force "$SrcCopy\dashboard\dist" "$Bundle\openwa\dashboard\dist"
Copy-Item -Force "$SrcCopy\package.json" "$Bundle\openwa\package.json"
Copy-Item -Force "$SrcCopy\LICENSE" "$Bundle\openwa\LICENSE"
Copy-Item -Force "$SrcCopy\LICENSE" "$Bundle\OPENWA_LICENSE_MIT.txt"
Copy-Item -Force (Join-Path $RepoRoot "native\adapters\openwa\openwa_client.py") "$Bundle\python-client\openwa_client.py"

Write-Host "Windows x64 OpenWA bundle staged at $Bundle"
$Iscc = "C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
$SuiteDir = Join-Path $PSScriptRoot "..\dist\BHOJANTRA-1.1.1-windows-x64"
if ((Test-Path $Iscc) -and (Test-Path $SuiteDir)) {
    $IssPath = Join-Path $PSScriptRoot "..\apps\windows\installer.iss"
    $OutDir = Join-Path $PSScriptRoot "..\dist"
    & $Iscc "/DAppVersion=1.1.1" "/DSourceDir=$((Resolve-Path $SuiteDir).Path)" "/DOutputDir=$((Resolve-Path $OutDir).Path)" $IssPath
    if ($LASTEXITCODE -ne 0) { throw "ISCC installer build failed ($LASTEXITCODE)" }
    Write-Host "Built single-file installer at $OutDir\BHOJANTRA-Setup-1.1.1-x64.exe"
} else {
    Write-Host "Package with Inno Setup using: iscc apps\windows\installer.iss (places openwa-bundle\ next to BHOJANTRA.exe)."
}
