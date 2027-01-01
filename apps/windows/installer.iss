; BHOJANTRA — Single-file Windows x64 Installer (Inno Setup 6)
; Bundles BHOJANTRA.exe, bhojantra-server.exe, bhojantra-print-agent.exe,
; OpenWA (Node 22 + Python 3.12 + built backend/dashboard), Local AI (micro-llm),
; QHD animated wallpaper, adapters, and open-source notices into one easy setup .exe.
;
; Build on Windows:
;   iscc /DAppVersion=1.1.0 /DSourceDir=..\..\dist\BHOJANTRA-1.1.0-windows-x64 /DOutputDir=..\..\dist installer.iss

#ifndef AppVersion
  #define AppVersion "1.1.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\BHOJANTRA-1.1.0-windows-x64"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
AppId={{B84F2A91-6C3D-4E87-9A15-7D2C0F48B910}
AppName=BHOJANTRA
AppVerName=BHOJANTRA {#AppVersion}
AppPublisher=Agrigence
AppPublisherURL=https://restr.agrigence.in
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
WizardImageFile=..\..\assets\branding\win-wizard-banner.bmp
WizardSmallImageFile=..\..\assets\branding\win-wizard-small.bmp
WizardImageStretch=yes
UninstallDisplayIcon={app}\BHOJANTRA.exe
UninstallDisplayName=BHOJANTRA (Campus wali coffee)
WizardStyle=modern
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

; Update & Reinstall Data Safety:
; - Stable AppId ensures newer versions upgrade in-place over the old install dir.
; - NO [UninstallDelete] rule removes %APPDATA%\CampusWaliCoffee or
;   %APPDATA%\campus-wali-coffee (app_state.json, backups, customers_memory.xlsx,
;   desktop_shell.json, kiosk_backup.json, OpenWA DB/sessions/secrets stay intact).
[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Excludes: "INSTALL_BHOJANTRA.cmd,INSTALL_README.txt,branding\*"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\BHOJANTRA"; Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Comment: "Campus wali coffee — BHOJANTRA Hospitality Suite"
Name: "{group}\Open Source Notices"; Filename: "{app}\THIRD_PARTY_NOTICES.md"
Name: "{group}\{cm:UninstallProgram,BHOJANTRA}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\BHOJANTRA"; Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Comment: "Campus wali coffee — BHOJANTRA Hospitality Suite"

[Run]
Filename: "{app}\BHOJANTRA.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,BHOJANTRA}"; Flags: nowait postinstall skipifsilent

[Code]
var
  StageLabel: TNewStaticText;
  DotTick: Integer;

procedure InitializeWizard();
begin
  StageLabel := TNewStaticText.Create(WizardForm.InstallingPage);
  StageLabel.Parent := WizardForm.InstallingPage;
  StageLabel.Left := WizardForm.ProgressGauge.Left;
  StageLabel.Top := WizardForm.ProgressGauge.Top + WizardForm.ProgressGauge.Height + ScaleY(10);
  StageLabel.Width := WizardForm.ProgressGauge.Width;
  StageLabel.Font.Color := $004C7A1F;
  StageLabel.Font.Style := [fsBold];
  StageLabel.Caption := 'Preparing BHOJANTRA native desktop engine...';
  DotTick := 0;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var
  Pct: Integer;
  Dots: String;
begin
  if (MaxProgress <= 0) or (StageLabel = nil) then Exit;
  Pct := (CurProgress * 100) div MaxProgress;
  DotTick := (DotTick + 1) mod 4;
  case DotTick of
    0: Dots := '';
    1: Dots := '.';
    2: Dots := '..';
    else Dots := '...';
  end;
  if Pct < 20 then
    StageLabel.Caption := 'Unpacking native desktop app, server & print agent' + Dots
  else if Pct < 55 then
    StageLabel.Caption := 'Setting up WhatsApp OpenWA sidecar (Node 22 + Python 3.12)' + Dots
  else if Pct < 80 then
    StageLabel.Caption := 'Installing offline Local AI (micro-llm) & QHD wallpaper' + Dots
  else if Pct < 95 then
    StageLabel.Caption := 'Configuring shortcuts & verifying existing user data stays safe' + Dots
  else
    StageLabel.Caption := 'Finalizing BHOJANTRA (restr.agrigence.in)' + Dots;
end;
