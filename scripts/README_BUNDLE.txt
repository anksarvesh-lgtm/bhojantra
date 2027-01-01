BHOJANTRA — Windows All-In-One Bundle (App + Sidecars + All Source Code)
==========================================================================

1. Extract this ENTIRE zip file to a short folder (for example: C:\BHOJANTRA-Bundle).
2. Double-click  INSTALL_ALL.cmd   (or run it from Command Prompt).

What INSTALL_ALL.cmd does automatically:
- Installs Visual C++ 2015-2022 Redistributable (x64) if winget is available.
- Copies the complete portable suite (BHOJANTRA.exe, bhojantra-server.exe,
  bhojantra-print-agent.exe, OpenWA with bundled Node 22 + Python 3.12,
  Local AI micro-llm, QHD animated wallpaper, adapters, notices) to:
    %USERPROFILE%\BHOJANTRA\portable\
- Copies ALL source codes, Cargo.lock, assets, adapters, docs, scripts,
  and CI workflows to:
    %USERPROFILE%\BHOJANTRA\source\
- Copies Android APKs (when included in the bundle) to:
    %USERPROFILE%\BHOJANTRA\android-apks\
- Installs BHOJANTRA-Setup-1.1.0-x64.exe (no Admin prompt needed by default)
  with Desktop & Start Menu shortcuts and launches the app.

Optional flags in Command Prompt (cmd.exe):
  INSTALL_ALL.cmd /wizard          Show the setup wizard UI
  INSTALL_ALL.cmd /portable-only   Copy all files without running Setup .exe
  INSTALL_ALL.cmd /dev             Also install Git, VS 2022 Build Tools,
                                   Rustup, Node.js LTS, Python 3.12, Inno Setup
  INSTALL_ALL.cmd /no-launch       Skip auto-launch at the end
  INSTALL_ALL.cmd /no-splash       Hide the graphical logo splash window

Developer rebuild:
  After running  INSTALL_ALL.cmd /dev  and reopening cmd.exe, run:
    BUILD_AND_RUN_SOURCE.cmd

Note on Windows SmartScreen:
  Because the installer is not EV code-signed, click "More info -> Run anyway"
  if Windows SmartScreen shows an unrecognized publisher warning.
