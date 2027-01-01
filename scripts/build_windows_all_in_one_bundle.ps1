# Builds the Windows All-In-One Bundle (Setup .exe + Portable Suite + All Source Code + CMD installer)
# Output: dist\BHOJANTRA-All-In-One-Bundle-1.1.0-windows-x64.zip
#
# Uses robocopy + Windows bsdtar (long-path safe over node_modules).

param(
    [string]$AppVersion = "1.1.0",
    [string]$RepoRoot = (Resolve-Path "$PSScriptRoot\..").Path,
    [string]$PortableDir = "",
    [string]$SetupExe = "",
    [string]$AndroidApksDir = ""
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($PortableDir)) {
    $PortableDir = Join-Path $RepoRoot "dist\BHOJANTRA-$AppVersion-windows-x64"
}
if ([string]::IsNullOrWhiteSpace($SetupExe)) {
    $SetupExe = Join-Path $RepoRoot "dist\BHOJANTRA-Setup-$AppVersion-x64.exe"
}

$BundleName = "BHOJANTRA-All-In-One-Bundle-$AppVersion-windows-x64"
$DistDir = Join-Path $RepoRoot "dist"
$Stage = Join-Path $DistDir $BundleName
$ZipOut = Join-Path $DistDir "$BundleName.zip"

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
if (Test-Path $ZipOut) { Remove-Item -Force $ZipOut }
New-Item -ItemType Directory -Force -Path "$Stage\portable", "$Stage\source" | Out-Null

# 1) Copy INSTALL_ALL.cmd, BUILD_AND_RUN_SOURCE.cmd, README_BUNDLE.txt & branding assets
Copy-Item -Force (Join-Path $RepoRoot "scripts\INSTALL_ALL.cmd") "$Stage\INSTALL_ALL.cmd"
Copy-Item -Force (Join-Path $RepoRoot "scripts\BUILD_AND_RUN_SOURCE.cmd") "$Stage\BUILD_AND_RUN_SOURCE.cmd"
Copy-Item -Force (Join-Path $RepoRoot "scripts\README_BUNDLE.txt") "$Stage\README_BUNDLE.txt"
New-Item -ItemType Directory -Force -Path "$Stage\branding" | Out-Null
Copy-Item -Force (Join-Path $RepoRoot "assets\branding\bhojantra-logo.png") "$Stage\branding\bhojantra-logo.png"
Copy-Item -Force (Join-Path $RepoRoot "assets\branding\bhojantra-emblem.png") "$Stage\branding\bhojantra-emblem.png"
Copy-Item -Force (Join-Path $RepoRoot "scripts\print_banner.ps1") "$Stage\branding\print_banner.ps1"
Copy-Item -Force (Join-Path $RepoRoot "scripts\show_splash.ps1") "$Stage\branding\show_splash.ps1"
Copy-Item -Force (Join-Path $RepoRoot "scripts\create_shortcuts.ps1") "$Stage\branding\create_shortcuts.ps1"

# 2) Copy single-file Windows installer if built
if (Test-Path $SetupExe) {
    Copy-Item -Force $SetupExe "$Stage\BHOJANTRA-Setup-$AppVersion-x64.exe"
}

# 3) Copy full portable Windows suite (app + server + print + OpenWA/Node/Python + AI + wallpaper)
if (Test-Path $PortableDir) {
    robocopy $PortableDir "$Stage\portable" /E /NFL /NDL /NJH /NJS /nc /ns /np | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy portable failed ($LASTEXITCODE)" }
} else {
    throw "Portable suite directory not found: $PortableDir"
}

# 4) Copy ALL repository source codes, assets, adapters, docs, scripts & workflows
robocopy $RepoRoot "$Stage\source" /E `
    /XD ".git" "target" "dist" "build" "node_modules" "__pycache__" ".gradle" `
    /XF ".DS_Store" "*.pyc" `
    /NFL /NDL /NJH /NJS /nc /ns /np | Out-Null
if ($LASTEXITCODE -ge 8) { throw "robocopy source failed ($LASTEXITCODE)" }

# 5) Optionally include Android APKs when staged locally/in CI
if (-not [string]::IsNullOrWhiteSpace($AndroidApksDir) -and (Test-Path $AndroidApksDir)) {
    New-Item -ItemType Directory -Force -Path "$Stage\android-apks" | Out-Null
    Copy-Item -Force (Join-Path $AndroidApksDir "*.apk") "$Stage\android-apks\" -ErrorAction SilentlyContinue
}

# 6) Pack long-path-safe zip using Windows bsdtar
tar.exe -a -cf $ZipOut -C $DistDir $BundleName
if ($LASTEXITCODE -ne 0) { throw "tar.exe failed ($LASTEXITCODE)" }

Get-Item $ZipOut | Format-Table Name, Length
