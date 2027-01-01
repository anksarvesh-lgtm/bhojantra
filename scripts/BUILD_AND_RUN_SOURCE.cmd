@echo off
setlocal
REM Builds and runs BHOJANTRA from the bundled source\ folder on Windows.
REM Requires: Rust (stable), VS 2022 C++ Build Tools + Windows SDK.

set "HERE=%~dp0"
if "%HERE:~-1%"=="\" set "HERE=%HERE:~0,-1%"
set "SRC=%HERE%\source"
if not exist "%SRC%\Cargo.toml" set "SRC=%HERE%\.."

if not exist "%SRC%\Cargo.toml" (
    echo [ERROR] Could not locate Cargo.toml under "%HERE%\source" or "%HERE%\..".
    exit /b 1
)

where cargo >nul 2>&1
if %ERRORLEVEL% NEQ 0 (
    echo [ERROR] Rust cargo is not on PATH. Run INSTALL_ALL.cmd /dev, then reopen cmd.exe.
    exit /b 1
)

pushd "%SRC%"
cargo test -p bhojantra-core -p bhojantra-messaging -p bhojantra-micro-llm -p bhojantra-print
if %ERRORLEVEL% NEQ 0 (
    popd
    exit /b %ERRORLEVEL%
)
cargo build --release -p bhojantra-windows -p bhojantra-server -p bhojantra-print
if %ERRORLEVEL% NEQ 0 (
    popd
    exit /b %ERRORLEVEL%
)
start "" "%SRC%\target\release\bhojantra-windows.exe"
popd
endlocal
exit /b 0
