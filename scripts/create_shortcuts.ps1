# Creates Desktop & Start Menu shortcuts for BHOJANTRA (safe with spaces in paths)
param(
    [Parameter(Mandatory = $true)][string]$InstallDir,
    [string]$ExeName = "BHOJANTRA.exe"
)

$ErrorActionPreference = "Stop"
$ExePath = Join-Path $InstallDir $ExeName
if (-not (Test-Path -LiteralPath $ExePath)) {
    throw "Executable not found: $ExePath"
}

$Shell = New-Object -ComObject WScript.Shell

# Desktop shortcut
$DesktopDir = [Environment]::GetFolderPath("Desktop")
$DesktopLnk = $Shell.CreateShortcut((Join-Path $DesktopDir "BHOJANTRA.lnk"))
$DesktopLnk.TargetPath = $ExePath
$DesktopLnk.WorkingDirectory = $InstallDir
$DesktopLnk.IconLocation = "$ExePath,0"
$DesktopLnk.Description = "Campus wali coffee - BHOJANTRA Hospitality Suite (Agrigence)"
$DesktopLnk.Save()

# Start Menu folder + shortcuts
$ProgramsDir = [Environment]::GetFolderPath("Programs")
$MenuDir = Join-Path $ProgramsDir "BHOJANTRA"
if (-not (Test-Path -LiteralPath $MenuDir)) {
    New-Item -ItemType Directory -Force -Path $MenuDir | Out-Null
}

$StartLnk = $Shell.CreateShortcut((Join-Path $MenuDir "BHOJANTRA.lnk"))
$StartLnk.TargetPath = $ExePath
$StartLnk.WorkingDirectory = $InstallDir
$StartLnk.IconLocation = "$ExePath,0"
$StartLnk.Description = "Campus wali coffee - BHOJANTRA Hospitality Suite (Agrigence)"
$StartLnk.Save()

$Notices = Join-Path $InstallDir "THIRD_PARTY_NOTICES.md"
if (Test-Path -LiteralPath $Notices) {
    $NoticeLnk = $Shell.CreateShortcut((Join-Path $MenuDir "Open Source Notices.lnk"))
    $NoticeLnk.TargetPath = $Notices
    $NoticeLnk.WorkingDirectory = $InstallDir
    $NoticeLnk.Description = "BHOJANTRA Open Source License Notices"
    $NoticeLnk.Save()
}

Write-Output "Shortcuts created on Desktop and Start Menu."
