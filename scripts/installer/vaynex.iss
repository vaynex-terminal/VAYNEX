; VAYNEX Windows installer (Inno Setup 6). Build:
;   ISCC.exe scripts\installer\vaynex.iss
; from the repository root after `cargo build --release`.

#define AppName "VAYNEX"
#define AppVersion "0.12.85"
#define AppExe "vaynex.exe"
; ISCC /DPUBLIC builds the GitHub installer from target-public (no packed chart history: it is
; downloaded); without it, the private installer from target\release (built --features private)
#ifdef PUBLIC
  #define SetupName "VAYNEX-Setup-" + AppVersion
#else
  #define SetupName "VAYNEX-Setup-" + AppVersion + "-private"
#endif

[Setup]
AppId={{6B4F2E1A-9C3D-4E57-A8B1-2D7C0E5F9A31}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
VersionInfoVersion={#AppVersion}
; a newer setup installs over the old one: same folder, VAYNEX closed first, no uninstall
UsePreviousAppDir=yes
PrivilegesRequiredOverridesAllowed=dialog
DisableDirPage=auto
DisableWelcomePage=yes
CloseApplications=force
RestartApplications=no
AppPublisher=VAYNEX
AppPublisherURL=https://github.com/vaynex-terminal/VAYNEX
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir=..\..\target\installer
OutputBaseFilename={#SetupName}
SetupIconFile=..\..\assets\app-icon\vaynex.ico
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/ultra
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
LicenseFile=..\..\LICENSE

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"
#ifdef PUBLIC
Name: "history"; Description: "Download the chart history now (old bars of gold, stocks, indices, forex, coins; a few minutes, once)"; GroupDescription: "Chart history:"
#endif

[Dirs]
; Only this data directory is writable by standard users. A pre-existing directory
; (including an existing portable cache) keeps its current access permissions.
Name: "{app}\cache"; Permissions: users-modify; Flags: uninsneveruninstall; Check: IsAdminInstallMode and NeedsCacheDirectory
Name: "{app}\cache"; Flags: uninsneveruninstall; Check: not IsAdminInstallMode

[Files]
#ifdef PUBLIC
Source: "..\..\target-public\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
#else
Source: "..\..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
#endif
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
#ifdef PUBLIC
Filename: "{app}\{#AppExe}"; Parameters: "--prefetch-history"; Description: "Start {#AppName} (downloads the chart history)"; Flags: nowait postinstall skipifsilent; Tasks: history
Filename: "{app}\{#AppExe}"; Description: "Start {#AppName}"; Flags: nowait postinstall skipifsilent; Tasks: not history
#else
Filename: "{app}\{#AppExe}"; Description: "Start {#AppName}"; Flags: nowait postinstall skipifsilent
#endif
; an update from inside VAYNEX installs silently and starts the new version
Filename: "{app}\{#AppExe}"; Flags: nowait; Check: IsRelaunch

[Code]
function NeedsCacheDirectory: Boolean;
begin
  Result := not DirExists(ExpandConstant('{app}\cache'));
end;

function IsRelaunch: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/RELAUNCH') = 0 then
      Result := True;
end;
