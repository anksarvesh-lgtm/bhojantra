@echo off
setlocal
title BHOJANTRA v1.1.0 - Windows Installer (Agrigence)
color 0F

REM BHOJANTRA Portable ZIP One-Click Installer
REM Extract this ZIP first, then double-click INSTALL_BHOJANTRA.cmd.
REM
REM Optional flags:
REM   /no-launch   Do not launch BHOJANTRA automatically when finished
REM   /no-splash   Run in console-only mode (skip graphical logo splash)
REM   /help        Show usage information

set "APP_VER=1.1.0"
set "SRC=%~dp0"
if "%SRC:~-1%"=="\" set "SRC=%SRC:~0,-1%"
set "INSTALL_DIR=%LOCALAPPDATA%\Programs\BHOJANTRA"
set "APP_EXE=%INSTALL_DIR%\BHOJANTRA.exe"
set "BRAND_DIR=%SRC%\branding"
set "LOGO_PNG=%BRAND_DIR%\bhojantra-logo.png"
set "BANNER_PS1=%BRAND_DIR%\print_banner.ps1"
set "SPLASH_PS1=%BRAND_DIR%\show_splash.ps1"
set "SHORTCUT_PS1=%BRAND_DIR%\create_shortcuts.ps1"
set "STATUS_FILE=%TEMP%\bhojantra_install_%RANDOM%_%RANDOM%.txt"

set "DO_LAUNCH=1"
set "DO_SPLASH=1"
set "HAS_PS=0"

:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="/no-launch" set "DO_LAUNCH=0"
if /I "%~1"=="/no-splash" set "DO_SPLASH=0"
if /I "%~1"=="/help" goto show_help
if /I "%~1"=="/?" goto show_help
shift
goto parse_args

:show_help
echo.
echo Usage: INSTALL_BHOJANTRA.cmd [/no-launch] [/no-splash] [/help]
echo.
echo   /no-launch   Skip launching BHOJANTRA after install finishes
echo   /no-splash   Skip the floating graphical logo splash window
echo.
exit /b 0

:args_done
mode con: cols=82 lines=32 >nul 2>&1
cls

where powershell.exe >nul 2>&1
if %ERRORLEVEL% EQU 0 set "HAS_PS=1"

call :show_banner "Portable Suite Installer"

REM Guard against running directly from inside Windows Explorer's ZIP preview
if exist "%SRC%\BHOJANTRA.exe" goto extracted_ok
echo.
echo  [!] BHOJANTRA.exe was not found next to this script.
echo.
echo  Please EXTRACT the entire ZIP file first:
echo    1. Right-click BHOJANTRA-%APP_VER%-windows-x64.zip
echo    2. Click "Extract All..." and choose a folder (e.g. C:\BHOJANTRA)
echo    3. Open the extracted folder and double-click INSTALL_BHOJANTRA.cmd
echo.
pause
exit /b 1

:extracted_ok
REM Launch optional frameless WinForms splash showing the real bhojantra-logo.png
if "%DO_SPLASH%"=="0" goto after_splash
if "%HAS_PS%"=="0" goto after_splash
if not exist "%SPLASH_PS1%" goto after_splash
> "%STATUS_FILE%" echo 5^|Starting BHOJANTRA v%APP_VER% installer...
start "" /min powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "%SPLASH_PS1%" -StatusFile "%STATUS_FILE%" -LogoPath "%LOGO_PNG%" -Version "%APP_VER%" -Subtitle "Portable Suite Installer"
:after_splash

echo  Install folder : %INSTALL_DIR%
echo  Source folder  : %SRC%
echo.

call :update_status 10 "Closing any running BHOJANTRA processes..."
echo  [==------------------]  10%%  Closing any running BHOJANTRA processes...
taskkill /F /IM BHOJANTRA.exe >nul 2>&1
taskkill /F /IM bhojantra-server.exe >nul 2>&1
taskkill /F /IM bhojantra-print-agent.exe >nul 2>&1

call :update_status 25 "Checking Visual C++ 2015-2022 Redistributable (x64)..."
echo  [=====---------------]  25%%  [1/4] Checking Visual C++ x64 runtime...
where winget >nul 2>&1
if %ERRORLEVEL% NEQ 0 goto skip_winget
winget install -e --id Microsoft.VCRedist.2015+.x64 --silent --accept-package-agreements --accept-source-agreements >nul 2>&1
echo                             Runtime ready (installed or already present).
goto step_2
:skip_winget
echo                             winget not found; continuing offline install.

:step_2
call :update_status 50 "Installing app, OpenWA (Node 22 + Python 3.12) and Local AI..."
echo  [==========----------]  50%%  [2/4] Copying BHOJANTRA suite files...
if not exist "%INSTALL_DIR%" mkdir "%INSTALL_DIR%"
robocopy "%SRC%" "%INSTALL_DIR%" /E /XD "%SRC%\branding" /XF "INSTALL_BHOJANTRA.cmd" "INSTALL_README.txt" /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_fail
echo                             Copied app, server, print agent, OpenWA, AI and wallpaper.
goto step_3

:copy_fail
set "RC=%ERRORLEVEL%"
call :update_status ERROR "Copy failed (exit %RC%). Close any open apps and retry."
echo.
echo  [ERROR] Failed to copy files to "%INSTALL_DIR%" (robocopy exit %RC%).
echo          Check disk space or close any running BHOJANTRA window and retry.
echo.
pause
exit /b %RC%

:step_3
call :update_status 82 "Creating Desktop and Start Menu shortcuts..."
echo  [================----]  82%%  [3/4] Creating Desktop and Start Menu shortcuts...
if "%HAS_PS%"=="0" goto skip_shortcuts
if not exist "%SHORTCUT_PS1%" goto skip_shortcuts
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%SHORTCUT_PS1%" -InstallDir "%INSTALL_DIR%" -ExeName "BHOJANTRA.exe" >nul 2>&1
if %ERRORLEVEL% EQU 0 goto shortcuts_ok
echo                             [WARN] Shortcut creation returned %ERRORLEVEL%.
goto step_4
:shortcuts_ok
echo                             Desktop and Start Menu shortcuts ready.
goto step_4
:skip_shortcuts
echo                             [INFO] PowerShell not available; launch "%APP_EXE%".

:step_4
call :update_status DONE "Installation complete! Launching BHOJANTRA..."
echo  [####################] 100%%  [4/4] Installation complete!
echo.
echo  =========================================================================
echo   BHOJANTRA v%APP_VER% installed successfully!
echo.
echo     App executable  : %APP_EXE%
echo     Desktop icon    : BHOJANTRA
echo     User data       : %%APPDATA%% preserved (zero data loss)
echo     Support         : info@agrigence.in   ^|   https://restr.agrigence.in
echo  =========================================================================
echo.
echo  Tip: If Windows SmartScreen appears on first launch, click
echo       "More info" -^> "Run anyway".
echo.

if "%DO_LAUNCH%"=="0" goto finish_no_launch
if not exist "%APP_EXE%" goto finish_no_launch
echo  Launching BHOJANTRA...
start "" "%APP_EXE%"
timeout /t 3 >nul 2>&1
goto finish

:finish_no_launch
echo  Setup finished. You can launch BHOJANTRA anytime from the Desktop icon.
timeout /t 3 >nul 2>&1

:finish
endlocal
exit /b 0

:update_status
if "%DO_SPLASH%"=="0" exit /b 0
> "%STATUS_FILE%" echo %~1^|%~2
exit /b 0

:show_banner
if "%HAS_PS%"=="0" goto ascii_fallback
if not exist "%BANNER_PS1%" goto ascii_fallback
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%BANNER_PS1%" -Version "%APP_VER%" -Subtitle "%~1"
if %ERRORLEVEL% EQU 0 exit /b 0
:ascii_fallback
echo.
echo  =========================================================================
echo     ____  _   _  ___      _    _    _   _   _____  ____     _
echo    ^| __ ^)^| ^| ^| ^|/ _ \    ^| ^|  / \  ^| \ ^| ^| ^|_   _^|^|  _ \   / \
echo    ^|  _ \^| ^|_^| ^| ^| ^| ^|_  ^| ^| / _ \ ^|  \^| ^|   ^| ^|  ^| ^|_^) ^| / _ \
echo    ^| ^|_^) ^|  _  ^| ^|_^| ^| ^|_^| ^|/ ___ \^| ^|\  ^|   ^| ^|  ^|  _ ^< / ___ \
echo    ^|____/^|_^| ^|_^|\___/ \___//_/   \_\_^| \_^|   ^|_^|  ^|_^| \_\_/   \_\
echo.
echo     Campus wali coffee  ^|  by Agrigence  ^|  v%APP_VER%
echo     %~1  ^|  restr.agrigence.in  ^|  info@agrigence.in
echo  -------------------------------------------------------------------------
echo   User data in %%APPDATA%% is ALWAYS preserved on updates and reinstalls.
echo  =========================================================================
echo.
exit /b 0
