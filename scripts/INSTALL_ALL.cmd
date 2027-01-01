@echo off
setlocal
title BHOJANTRA v1.1.0 - All-In-One Bundle Installer (Agrigence)
color 0F

REM BHOJANTRA - Offline All-In-One Windows Bundle Installer
REM Extract this ZIP first, then double-click INSTALL_ALL.cmd.
REM
REM Optional flags:
REM   /wizard         Show the graphical setup wizard instead of silent install
REM   /portable-only  Only copy portable app + source files (skip Setup .exe)
REM   /dev            Also install build tools (Git, VS 2022 Build Tools, Rust, Node, Python, Inno Setup)
REM   /no-launch      Do not launch BHOJANTRA automatically when finished
REM   /no-splash      Run in console-only mode (skip graphical logo splash)
REM   /help           Show usage information

set "APP_VER=1.1.0"
set "SRC=%~dp0"
if "%SRC:~-1%"=="\" set "SRC=%SRC:~0,-1%"
set "DEST=%USERPROFILE%\BHOJANTRA"
set "APP_EXE=%LOCALAPPDATA%\Programs\BHOJANTRA\BHOJANTRA.exe"
set "SETUP_EXE=%SRC%\BHOJANTRA-Setup-%APP_VER%-x64.exe"
set "BRAND_DIR=%SRC%\branding"
set "LOGO_PNG=%BRAND_DIR%\bhojantra-logo.png"
set "BANNER_PS1=%BRAND_DIR%\print_banner.ps1"
set "SPLASH_PS1=%BRAND_DIR%\show_splash.ps1"
set "STATUS_FILE=%TEMP%\bhojantra_bundle_%RANDOM%_%RANDOM%.txt"

set "DO_WIZARD=0"
set "PORTABLE_ONLY=0"
set "DO_DEV=0"
set "DO_LAUNCH=1"
set "DO_SPLASH=1"
set "HAS_PS=0"

:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="/wizard" set "DO_WIZARD=1"
if /I "%~1"=="/portable-only" set "PORTABLE_ONLY=1"
if /I "%~1"=="/dev" set "DO_DEV=1"
if /I "%~1"=="/no-launch" set "DO_LAUNCH=0"
if /I "%~1"=="/no-splash" set "DO_SPLASH=0"
if /I "%~1"=="/help" goto show_help
if /I "%~1"=="/?" goto show_help
shift
goto parse_args

:show_help
echo.
echo Usage: INSTALL_ALL.cmd [/wizard] [/portable-only] [/dev] [/no-launch] [/no-splash]
echo.
exit /b 0

:args_done
mode con: cols=82 lines=36 >nul 2>&1
cls

where powershell.exe >nul 2>&1
if %ERRORLEVEL% EQU 0 set "HAS_PS=1"

call :show_banner "All-In-One Bundle Installer"

REM Guard against running directly from inside Explorer's temporary ZIP preview
if exist "%SRC%\portable" goto extracted_ok
if exist "%SETUP_EXE%" goto extracted_ok
echo.
echo  [!] Bundle files were not found next to this script.
echo.
echo  Please EXTRACT the entire ZIP file first:
echo    1. Right-click BHOJANTRA-All-In-One-Bundle-%APP_VER%-windows-x64.zip
echo    2. Click "Extract All..." and choose a short folder (e.g. C:\BHOJANTRA-Bundle)
echo    3. Open the extracted folder and double-click INSTALL_ALL.cmd
echo.
pause
exit /b 1

:extracted_ok
if "%DO_SPLASH%"=="0" goto after_splash
if "%HAS_PS%"=="0" goto after_splash
if not exist "%SPLASH_PS1%" goto after_splash
> "%STATUS_FILE%" echo 5^|Starting BHOJANTRA All-In-One Installer...
start "" /min powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "%SPLASH_PS1%" -StatusFile "%STATUS_FILE%" -LogoPath "%LOGO_PNG%" -Version "%APP_VER%" -Subtitle "All-In-One Bundle Installer"
:after_splash

echo  Bundle folder : %SRC%
echo  Install files : %DEST%
echo.

if not exist "%DEST%" mkdir "%DEST%"
if not exist "%DEST%\portable" mkdir "%DEST%\portable"
if not exist "%DEST%\source" mkdir "%DEST%\source"
if not exist "%DEST%\android-apks" mkdir "%DEST%\android-apks"
if not exist "%DEST%\installer" mkdir "%DEST%\installer"

call :update_status 10 "Closing any running BHOJANTRA processes..."
taskkill /F /IM BHOJANTRA.exe >nul 2>&1
taskkill /F /IM bhojantra-server.exe >nul 2>&1
taskkill /F /IM bhojantra-print-agent.exe >nul 2>&1

call :update_status 20 "Checking Visual C++ 2015-2022 Redistributable (x64)..."
echo  [====----------------]  20%%  [1/5] Checking Visual C++ x64 runtime...
where winget >nul 2>&1
if %ERRORLEVEL% NEQ 0 goto skip_vc_winget
winget install -e --id Microsoft.VCRedist.2015+.x64 --silent --accept-package-agreements --accept-source-agreements >nul 2>&1
echo                             Done (installed or already present).
goto step_2
:skip_vc_winget
echo                             winget not available; skipping online VC++ check.

:step_2
call :update_status 40 "Copying portable suite (OpenWA, Node 22, Python 3.12, AI)..."
echo  [========------------]  40%%  [2/5] Copying portable suite...
if not exist "%SRC%\portable" goto skip_portable
robocopy "%SRC%\portable" "%DEST%\portable" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_portable_fail
echo                             Copied to "%DEST%\portable".
goto step_3
:copy_portable_fail
set "RC=%ERRORLEVEL%"
call :update_status ERROR "Failed copying portable suite (exit %RC%)."
echo  [ERROR] Failed copying portable suite (robocopy exit %RC%).
pause
exit /b %RC%
:skip_portable
echo                             [SKIP] "%SRC%\portable" not found in this bundle.

:step_3
call :update_status 60 "Copying source codes, assets, adapters, docs and scripts..."
echo  [============--------]  60%%  [3/5] Copying all source codes and assets...
if not exist "%SRC%\source" goto skip_source
robocopy "%SRC%\source" "%DEST%\source" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_source_fail
echo                             Copied to "%DEST%\source".
goto step_3b
:copy_source_fail
set "RC=%ERRORLEVEL%"
call :update_status ERROR "Failed copying source code (exit %RC%)."
echo  [ERROR] Failed copying source code (robocopy exit %RC%).
pause
exit /b %RC%
:skip_source
echo                             [SKIP] "%SRC%\source" not found in this bundle.

:step_3b
if not exist "%SRC%\android-apks" goto step_4
robocopy "%SRC%\android-apks" "%DEST%\android-apks" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_apks_fail
echo                             Copied Android APKs to "%DEST%\android-apks".
goto step_4
:copy_apks_fail
set "RC=%ERRORLEVEL%"
call :update_status ERROR "Failed copying Android APKs (exit %RC%)."
echo  [ERROR] Failed copying Android APKs (robocopy exit %RC%).
pause
exit /b %RC%

:step_4
call :update_status 80 "Installing BHOJANTRA desktop app..."
echo  [================----]  80%%  [4/5] Installing BHOJANTRA desktop app...
if "%PORTABLE_ONLY%"=="1" goto skip_setup
if not exist "%SETUP_EXE%" goto missing_setup
copy /Y "%SETUP_EXE%" "%DEST%\installer\BHOJANTRA-Setup-%APP_VER%-x64.exe" >nul
if "%DO_WIZARD%"=="1" goto run_wizard
start /wait "" "%SETUP_EXE%" /CURRENTUSER /SP- /VERYSILENT /NORESTART /TASKS=desktopicon
if %ERRORLEVEL% EQU 0 goto setup_ok
echo                             Silent install returned %ERRORLEVEL%; opening setup wizard...
:run_wizard
start /wait "" "%SETUP_EXE%"
if %ERRORLEVEL% NEQ 0 goto setup_fail
:setup_ok
echo                             Installed to "%LOCALAPPDATA%\Programs\BHOJANTRA".
goto step_5
:setup_fail
set "RC=%ERRORLEVEL%"
call :update_status ERROR "Setup exited with code %RC%."
echo  [ERROR] Setup exited with code %RC%.
pause
exit /b %RC%
:skip_setup
echo                             [SKIP] /portable-only selected.
goto step_5
:missing_setup
echo                             [WARN] "%SETUP_EXE%" not found; use "%DEST%\portable\BHOJANTRA.exe".

:step_5
if "%DO_DEV%"=="0" goto step_5_skip_dev
call :update_status 92 "Installing Windows developer build tools via winget..."
echo  [==================--]  92%%  [5/5] Installing developer build tools...
where winget >nul 2>&1
if %ERRORLEVEL% NEQ 0 goto dev_no_winget
winget install -e --id Git.Git --accept-package-agreements --accept-source-agreements
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-package-agreements --accept-source-agreements --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install -e --id Rustlang.Rustup --accept-package-agreements --accept-source-agreements
winget install -e --id OpenJS.NodeJS.LTS --accept-package-agreements --accept-source-agreements
winget install -e --id Python.Python.3.12 --accept-package-agreements --accept-source-agreements
winget install -e --id JRSoftware.InnoSetup --accept-package-agreements --accept-source-agreements
echo                             Dev tools installed. Reopen cmd.exe before BUILD_AND_RUN_SOURCE.cmd.
goto finish_banner
:dev_no_winget
echo                             [WARN] winget not available; install build tools manually.
goto finish_banner

:step_5_skip_dev
echo  [####################] 100%%  [5/5] Done. (Tip: re-run with /dev for build tools.)

:finish_banner
call :update_status DONE "All-In-One installation complete! Launching BHOJANTRA..."
echo.
echo  =========================================================================
echo   BHOJANTRA v%APP_VER% All-In-One Bundle is ready!
echo.
echo     Installed app   : %APP_EXE%
echo     Portable suite  : %DEST%\portable\BHOJANTRA.exe
echo     Source code     : %DEST%\source
echo     User data       : %%APPDATA%% preserved (zero data loss)
echo     Support         : info@agrigence.in   ^|   https://restr.agrigence.in
echo  =========================================================================
echo.

if "%DO_LAUNCH%"=="0" goto finish_no_launch
if "%PORTABLE_ONLY%"=="1" goto finish_no_launch
if not exist "%APP_EXE%" goto finish_no_launch
echo  Launching BHOJANTRA...
start "" "%APP_EXE%"
timeout /t 3 >nul 2>&1
goto finish

:finish_no_launch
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
