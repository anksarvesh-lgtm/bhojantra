; BHOJANTRA — Single-file Windows x64 Installer (Inno Setup 6)
; Bundles BHOJANTRA.exe, bhojantra-server.exe, bhojantra-print-agent.exe,
; OpenWA (Node 22 + Python 3.12 + built backend/dashboard), Local AI (micro-llm),
; QHD animated wallpaper, adapters, and open-source notices into one easy setup .exe.
;
; Build on Windows:
;   iscc /DAppVersion=1.0.0 /DSourceDir=..\..\dist\BHOJANTRA-1.0.0-windows-x64 /DOutputDir=..\..\dist installer.iss

#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\BHOJANTRA-1.0.0-windows-x64"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
AppId={{B84F2A91-6C3D-4E87-9A15-7D2C0F48B910}
AppName=BHOJANTRA
AppVerName=BHOJANTRA {#AppVersion}
AppPublisher=Agrigence
AppPublisherURL=https://github.com/anksarvesh-lgtm/bhojantra
AppSupportURL=https://github.com/anksarvesh-lgtm/bhojantra/issues
AppUpdatesURL=https://github.com/anksarvesh-lgtm/bhojantra/releases
AppContact=info@agrigence.in
DefaultDirName={autopf}\BHOJANTRA
DefaultGroupName=BHOJANTRA
AllowNoIcons=yes
; Non-technical friendly: install per-user with no UAC/Admin prompt by default,
; while still letting IT admins choose "Install for all users" from the dialog.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=BHOJANTRA-Setup-{#AppVersion}-x64
SetupIconFile=bhojantra.ico
UninstallDisplayIcon={app}\BHOJANTRA.exe
UninstallDisplayName=BHOJANTRA (Campus wali coffee)
WizardStyle=modern
WizardResizable=no
DisableWelcomePage=no
CloseApplications=yes
CloseApplicationsFilter=BHOJANTRA.exe,bhojantra-server.exe,bhojantra-print-agent.exe
RestartApplications=no
; Strong, fast single-file compression across 40k+ OpenWA/Node/Python files
Compression=lzma2/fast
SolidCompression=yes
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=4
LZMADictionarySize=32768
VersionInfoVersion={#AppVersion}.0
VersionInfoCompany=Agrigence
VersionInfoDescription=BHOJANTRA Hospitality Suite Installer
VersionInfoProductName=BHOJANTRA
VersionInfoProductVersion={#AppVersion}
VersionInfoCopyright=Copyright (c) 2026 Agrigence

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\BHOJANTRA"; Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Comment: "Campus wali coffee — BHOJANTRA Hospitality Suite"
Name: "{group}\Open Source Notices"; Filename: "{app}\THIRD_PARTY_NOTICES.md"
Name: "{group}\{cm:UninstallProgram,BHOJANTRA}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\BHOJANTRA"; Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Comment: "Campus wali coffee — BHOJANTRA Hospitality Suite"

[Run]
Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,BHOJANTRA}"; Flags: nowait postinstall skipifsilent
