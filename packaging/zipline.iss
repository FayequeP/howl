#ifndef AppVersion
  #error AppVersion must be set to the Cargo package version
#endif

#define ProductIni AddBackslash(SourcePath) + "product.ini"
#define AppName ReadIni(ProductIni, "Product", "Name", "")
#define AppPublisher ReadIni(ProductIni, "Product", "Publisher", "")
#define AppURL ReadIni(ProductIni, "Product", "URL", "")
#define AppGuid ReadIni(ProductIni, "Product", "AppGuid", "")
#define CliExe ReadIni(ProductIni, "Files", "CliExe", "")
#define TrayExe ReadIni(ProductIni, "Files", "TrayExe", "")
#define DataDir ReadIni(ProductIni, "Files", "DataDir", "")
#define CredentialPrefix ReadIni(ProductIni, "Files", "CredentialPrefix", "")
#define TrayWindowClass ReadIni(ProductIni, "Files", "TrayWindowClass", "")
#if AppName == "" || AppGuid == "" || TrayExe == "" || DataDir == ""
  #error packaging/product.ini is missing a required value
#endif
#define AppIcon "app-icon.ico"
#define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"

[Setup]
AppId={{{#AppGuid}}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
MinVersion=10.0
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
SetupIconFile=..\assets\brand\windows\{#AppIcon}
WizardImageFile=..\assets\brand\windows\installer\wizard-image-*.bmp
WizardSmallImageFile=..\assets\brand\windows\installer\wizard-small-image-*.bmp
UninstallDisplayIcon={app}\{#AppIcon}
UninstallDisplayName={#AppName}
OutputDir=..\target\installer
OutputBaseFilename={#AppName}-{#AppVersion}-windows-x64-setup

[Tasks]
Name: autostart; Description: "Start {#AppName} with Windows"

[Files]
Source: "..\target\release\{#CliExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\{#TrayExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\brand\windows\{#AppIcon}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\brand\windows\tray-*.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "remove-user-data.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#AppName}"; Filename: "{app}\{#TrayExe}"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppIcon}"

[InstallDelete]
Type: files; Name: "{userprograms}\Zipline Tray.lnk"

[Registry]
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#TrayExe}"""; Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "{#RunKey}"; ValueType: none; ValueName: "{#AppName}"; Flags: deletevalue; Tasks: not autostart

[Run]
Filename: "{app}\{#TrayExe}"; Description: "Launch {#AppName} to finish first-run setup"; Flags: nowait postinstall skipifsilent

[CustomMessages]
RemoveUserData=Also remove {#AppName}'s downloaded voice models, settings, logs, saved sign-ins and API keys?%n%nThis deletes %1 and the saved {#AppName} entries in Windows Credential Manager. Choose No to keep them for a later reinstall.
RemoveUserDataFailed=Some of {#AppName}'s data could not be removed. Delete %1 by hand.

[Code]
const
  StartupApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';

function HasSwitch(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Name) = 0 then
      Result := True;
end;

function CredEnumerate(Filter: String; Flags: DWORD; var Count: DWORD; var Credentials: Longint): BOOL;
  external 'CredEnumerateW@advapi32.dll stdcall';
procedure CredFree(Buffer: Longint);
  external 'CredFree@advapi32.dll stdcall';

function HasSavedCredentials: Boolean;
var
  Count: DWORD;
  List: Longint;
begin
  Count := 0;
  List := 0;
  Result := CredEnumerate('{#CredentialPrefix}*', 0, Count, List);
  if Result then
    CredFree(List);
  Result := Result and (Count > 0);
end;

function DataPath: String;
begin
  Result := ExpandConstant('{localappdata}\{#DataDir}');
end;

procedure StopRunningApp;
var
  ResultCode, Waited: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'),
    '/F /IM "{#TrayExe}" /IM "{#CliExe}" /FI "USERNAME eq ' + GetUserNameString + '"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Waited := 0;
  while (FindWindowByClassName('{#TrayWindowClass}') <> 0) and (Waited < 5000) do
  begin
    Sleep(100);
    Waited := Waited + 100;
  end;
  Sleep(500);
end;

procedure RemoveUserData;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\remove-user-data.ps1') +
    '" -DataDir "' + DataPath + '" -CredentialPrefix "{#CredentialPrefix}"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if DirExists(DataPath) then
    DelTree(DataPath, True, True, True);
  if (ResultCode <> 0) or DirExists(DataPath) then
    SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveUserDataFailed'), [DataPath]), mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningApp;
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    StopRunningApp;
    if HasSwitch('/PURGEDATA') or
      ((DirExists(DataPath) or HasSavedCredentials) and
       (SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveUserData'), [DataPath]),
          mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES)) then
      RemoveUserData;
  end;
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#AppName}');
end;
