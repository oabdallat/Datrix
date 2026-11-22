; Built by release.yml:  iscc /DAppVersion=0.0.1 /DExe=<path to datrix-app.exe> packaging\windows\datrix.iss
#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z
#endif
#ifndef Exe
  #error Pass /DExe=<path to datrix-app.exe>
#endif
#define Name "Datrix"
#define ExeName "Datrix.exe"
#define Root "..\.."

[Setup]
AppId={{7E0A4C52-3B1D-4F0E-9D2B-5A8C1F6E9B34}
AppName={#Name}
AppVersion={#AppVersion}
AppPublisher=Datrix
DefaultDirName={autopf}\{#Name}
DefaultGroupName={#Name}
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\{#ExeName}
SetupIconFile={#Root}\crates\datrix-app\assets\brand\icon.ico
LicenseFile={#Root}\LICENSE
VersionInfoVersion={#AppVersion}.0
OutputDir={#Root}\dist
OutputBaseFilename=datrix-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Per-user by default (no admin prompt); the wizard offers "for all users".
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "{#ExeName}"; Flags: ignoreversion
Source: "{#Root}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\THIRD_PARTY.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#Name}"; Filename: "{app}\{#ExeName}"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\{#ExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#ExeName}"; Description: "Launch {#Name}"; Flags: nowait postinstall skipifsilent
