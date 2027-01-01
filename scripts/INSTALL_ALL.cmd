@echo off
setlocal
REM BHOJANTRA - Offline All-In-One Windows Bundle Installer
REM Double-click this file OR run from cmd.exe inside the extracted bundle folder.
REM
REM Optional flags:
REM   /wizard         Show the graphical setup wizard instead of silent install
REM   /portable-only  Only copy portable app + source files (skip Setup .exe)
REM   /dev            Also install build tools (Git, VS 2022 Build Tools, Rust, Node, Python, Inno Setup)
REM   /no-launch      Do not launch BHOJANTRA automatically when finished

set "SRC=%~dp0"
if "%SRC:~-1%"=="\" set "SRC=%SRC:~0,-1%"
set "DEST=%USERPROFILE%\BHOJANTRA"
set "APP_EXE=%LOCALAPPDATA%\Programs\BHOJANTRA\BHOJANTRA.exe"
set "SETUP_EXE=%SRC%\BHOJANTRA-Setup-1.1.0-x64.exe"

set "DO_WIZARD=0"
set "PORTABLE_ONLY=0"
set "DO_DEV=0"
set "DO_LAUNCH=1"

:parse_args
if "%~1"=="" goto args_done
if /I "%~1"=="/wizard" set "DO_WIZARD=1"
if /I "%~1"=="/portable-only" set "PORTABLE_ONLY=1"
if /I "%~1"=="/dev" set "DO_DEV=1"
if /I "%~1"=="/no-launch" set "DO_LAUNCH=0"
shift
goto parse_args
:args_done

echo ============================================================
echo  BHOJANTRA - All-In-One Windows Bundle Installer
echo  Bundle folder : %SRC%
echo  Install files : %DEST%
echo ============================================================
echo.

if not exist "%DEST%" mkdir "%DEST%"
if not exist "%DEST%\portable" mkdir "%DEST%\portable"
if not exist "%DEST%\source" mkdir "%DEST%\source"
if not exist "%DEST%\android-apks" mkdir "%DEST%\android-apks"
if not exist "%DEST%\installer" mkdir "%DEST%\installer"

echo [1/5] Checking Visual C++ 2015-2022 Redistributable (x64)...
where winget >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    winget install -e --id Microsoft.VCRedist.2015+.x64 --silent --accept-package-agreements --accept-source-agreements >nul 2>&1
    echo   Done (installed or already present).
) else (
    echo   winget not available; skipping online VC++ check.
)

echo [2/5] Copying portable suite (app + server + print agent + OpenWA + AI + wallpaper)...
if not exist "%SRC%\portable" goto skip_portable
robocopy "%SRC%\portable" "%DEST%\portable" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_portable_fail
echo   Copied to "%DEST%\portable".
goto step_3
:copy_portable_fail
echo   [ERROR] Failed copying portable suite (robocopy exit %ERRORLEVEL%).
exit /b %ERRORLEVEL%
:skip_portable
echo   [SKIP] "%SRC%\portable" not found in this bundle.

:step_3
echo [3/5] Copying all source codes, assets, adapters, docs, and scripts...
if not exist "%SRC%\source" goto skip_source
robocopy "%SRC%\source" "%DEST%\source" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_source_fail
echo   Copied to "%DEST%\source".
goto step_3b
:copy_source_fail
echo   [ERROR] Failed copying source code (robocopy exit %ERRORLEVEL%).
exit /b %ERRORLEVEL%
:skip_source
echo   [SKIP] "%SRC%\source" not found in this bundle.

:step_3b
if not exist "%SRC%\android-apks" goto step_4
robocopy "%SRC%\android-apks" "%DEST%\android-apks" /E /NFL /NDL /NJH /NJS /nc /ns /np >nul
if %ERRORLEVEL% GEQ 8 goto copy_apks_fail
echo   Copied Android APKs to "%DEST%\android-apks".
goto step_4
:copy_apks_fail
echo   [ERROR] Failed copying Android APKs (robocopy exit %ERRORLEVEL%).
exit /b %ERRORLEVEL%

:step_4

echo [4/5] Installing BHOJANTRA desktop app...
if "%PORTABLE_ONLY%"=="1" goto skip_setup
if not exist "%SETUP_EXE%" goto missing_setup
copy /Y "%SETUP_EXE%" "%DEST%\installer\BHOJANTRA-Setup-1.1.0-x64.exe" >nul
if "%DO_WIZARD%"=="1" goto run_wizard
start /wait "" "%SETUP_EXE%" /CURRENTUSER /SP- /VERYSILENT /NORESTART /TASKS=desktopicon
if %ERRORLEVEL% EQU 0 goto setup_ok
echo   Silent install returned %ERRORLEVEL%; opening interactive setup wizard...
:run_wizard
start /wait "" "%SETUP_EXE%"
if %ERRORLEVEL% NEQ 0 goto setup_fail
:setup_ok
echo   Installed to "%LOCALAPPDATA%\Programs\BHOJANTRA".
goto step_5
:setup_fail
echo   [ERROR] Setup exited with code %ERRORLEVEL%.
exit /b %ERRORLEVEL%
:skip_setup
echo   [SKIP] /portable-only selected.
goto step_5
:missing_setup
echo   [WARN] "%SETUP_EXE%" not found; use "%DEST%\portable\BHOJANTRA.exe" directly.
:step_5

if "%DO_DEV%"=="1" (
    echo [5/5] Installing Windows developer build tools via winget...
    where winget >nul 2>&1
    if %ERRORLEVEL% EQU 0 (
        winget install -e --id Git.Git --accept-package-agreements --accept-source-agreements
        winget install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-package-agreements --accept-source-agreements --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
        winget install -e --id Rustlang.Rustup --accept-package-agreements --accept-source-agreements
        winget install -e --id OpenJS.NodeJS.LTS --accept-package-agreements --accept-source-agreements
        winget install -e --id Python.Python.3.12 --accept-package-agreements --accept-source-agreements
        winget install -e --id JRSoftware.InnoSetup --accept-package-agreements --accept-source-agreements
        echo   Dev tools installed. Close and reopen cmd.exe before running BUILD_AND_RUN_SOURCE.cmd.
    ) else (
        echo   [WARN] winget not available; install Git, VS 2022 Build Tools, Rustup, Node LTS, Python 3.12, and Inno Setup manually.
    )
) else (
    echo [5/5] Done. (Tip: re-run with /dev to also install developer build tools.)
)

echo.
echo All files are ready under: %DEST%
echo   - Installed app : %APP_EXE%
echo   - Portable suite: %DEST%\portable\BHOJANTRA.exe
echo   - Source code   : %DEST%\source
echo.

if "%DO_LAUNCH%"=="1" if "%PORTABLE_ONLY%"=="0" if exist "%APP_EXE%" (
    start "" "%APP_EXE%"
)

endlocal
exit /b 0
