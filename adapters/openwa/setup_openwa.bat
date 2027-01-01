@echo off
setlocal
REM Windows launcher for BHOJANTRA OpenWA (WhatsApp) pre-planned Python setup.
set "SCRIPT_DIR=%~dp0"

where py >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    py -3 "%SCRIPT_DIR%setup_openwa.py" %*
    exit /b %ERRORLEVEL%
)

where python >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    python "%SCRIPT_DIR%setup_openwa.py" %*
    exit /b %ERRORLEVEL%
)

echo Python 3 not found. Checking winget...
where winget >nul 2>&1
if %ERRORLEVEL% EQU 0 (
    echo Installing Python 3.12 via winget...
    winget install -e --id Python.Python.3.12 --accept-source-agreements --accept-package-agreements
    if %ERRORLEVEL% NEQ 0 exit /b %ERRORLEVEL%
    py -3 "%SCRIPT_DIR%setup_openwa.py" %*
    exit /b %ERRORLEVEL%
)

echo Please install Python 3.12 from https://www.python.org/downloads/windows/ and re-run.
exit /b 1
