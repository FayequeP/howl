#ifndef ZiplineVersion
  #error ZiplineVersion must be set to the Cargo package version
#endif

[Setup]
AppId={{F68E1FBF-B54F-4D47-9C8C-562A057B8F87}
AppName=Zipline
AppVersion={#ZiplineVersion}
DefaultDirName={autopf}\Zipline
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\zipline.exe
OutputDir=..\target\installer
OutputBaseFilename=Zipline-{#ZiplineVersion}-windows-x64-setup

[Files]
Source: "..\target\release\zipline.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\zipline-tray.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Zipline"; Filename: "{cmd}"; Parameters: "/D /K .\zipline.exe"; WorkingDir: "{app}"; IconFilename: "{app}\zipline.exe"
Name: "{userprograms}\Zipline Tray"; Filename: "{app}\zipline-tray.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\zipline-tray.exe"; Description: "Launch Zipline to finish first-run setup"; Flags: nowait postinstall skipifsilent
