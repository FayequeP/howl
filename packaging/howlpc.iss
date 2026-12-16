#ifndef AppVersion
  #error AppVersion must be set to the Cargo package version
#endif

#define ProductIni AddBackslash(SourcePath) + "product.ini"
#define AppName ReadIni(ProductIni, "Product", "Name", "")
#define ProductId ReadIni(ProductIni, "Product", "Id", "")
#define AppPublisher ReadIni(ProductIni, "Product", "Publisher", "")
#define AppURL ReadIni(ProductIni, "Product", "URL", "")
#define AppGuid ReadIni(ProductIni, "Product", "AppGuid", "")
#define CliExe ReadIni(ProductIni, "Files", "CliExe", "")
#define TrayExe ReadIni(ProductIni, "Files", "TrayExe", "")
#define DataDir ReadIni(ProductIni, "Files", "DataDir", "")
#define CredentialPrefix ReadIni(ProductIni, "Files", "CredentialPrefix", "")
#define TrayWindowClass ReadIni(ProductIni, "Files", "TrayWindowClass", "")
#define ZiplineName ReadIni(ProductIni, "Zipline", "Name", "")
#define ZiplineCliExe ReadIni(ProductIni, "Zipline", "CliExe", "")
#define ZiplineTrayExe ReadIni(ProductIni, "Zipline", "TrayExe", "")
#define ZiplineDataDir ReadIni(ProductIni, "Zipline", "DataDir", "")
#define ZiplineCredentialPrefix ReadIni(ProductIni, "Zipline", "CredentialPrefix", "")
#define ZiplineTrayWindowClass ReadIni(ProductIni, "Zipline", "TrayWindowClass", "")
#if AppName == "" || ProductId == "" || AppGuid == "" || TrayExe == "" || DataDir == ""
  #error packaging/product.ini is missing a required value
#endif
#if ZiplineName == "" || ZiplineTrayExe == "" || ZiplineDataDir == "" || ZiplineCredentialPrefix == ""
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
DefaultDirName={code:DefaultInstallDir}
UsePreviousAppDir=no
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
OutputBaseFilename={#ProductId}-{#AppVersion}-windows-x64-setup
Compression=lzma2/ultra64
SolidCompression=yes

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
Type: files; Name: "{userprograms}\{#ZiplineName} Tray.lnk"
Type: files; Name: "{userprograms}\{#ZiplineName}.lnk"

[Registry]
Root: HKCU; Subkey: "{#RunKey}"; ValueType: string; ValueName: "{#ProductId}"; ValueData: """{app}\{#TrayExe}"""; Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "{#RunKey}"; ValueType: none; ValueName: "{#ProductId}"; Flags: deletevalue; Tasks: not autostart
Root: HKCU; Subkey: "{#RunKey}"; ValueType: none; ValueName: "{#ZiplineName}"; Flags: deletevalue

[Run]
Filename: "{app}\{#TrayExe}"; Description: "Launch {#AppName} to finish first-run setup"; Flags: nowait postinstall skipifsilent

[CustomMessages]
RemoveUserData=Also remove {#AppName}'s downloaded voice models, settings, logs, saved sign-ins and API keys?%n%nThis deletes:%n%1%nChoose No to keep them for a later reinstall.
RemoveUserDataFailed=Some of {#AppName}'s data could not be removed. Delete %1 by hand.

[Code]
const
  StartupApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{{#AppGuid}}_is1';

var
  PreviousDir: String;

function InitializeSetup: Boolean;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, UninstallKey, 'Inno Setup: App Path', PreviousDir) then
    PreviousDir := '';
  Result := True;
end;

// Zipline installed into a folder named after it; move that install to the new
// folder, but keep any folder the user chose.
function IsZiplineDefaultDir(const Dir: String): Boolean;
begin
  Result := CompareText(RemoveBackslashUnlessRoot(Dir), ExpandConstant('{autopf}\{#ZiplineName}')) = 0;
end;

function DefaultInstallDir(Param: String): String;
begin
  if (PreviousDir <> '') and not IsZiplineDefaultDir(PreviousDir) then
    Result := PreviousDir
  else
    Result := ExpandConstant('{autopf}\{#ProductId}');
end;

// Zipline's two programs never stay beside Howl, whichever folder Howl uses. Zipline's
// other files are removed too when Howl moved out of Zipline's default folder.
procedure RemoveZiplineProgramFiles;
var
  Dir: String;
begin
  if PreviousDir = '' then
    exit;
  Dir := RemoveBackslashUnlessRoot(PreviousDir);
  DeleteFile(Dir + '\{#ZiplineCliExe}');
  DeleteFile(Dir + '\{#ZiplineTrayExe}');
  if not IsZiplineDefaultDir(Dir) or (CompareText(Dir, ExpandConstant('{app}')) = 0) then
    exit;
  DeleteFile(Dir + '\{#AppIcon}');
  DeleteFile(Dir + '\remove-user-data.ps1');
  DeleteFile(Dir + '\LICENSE.txt');
  DeleteFile(Dir + '\THIRD-PARTY-NOTICES.txt');
  DelTree(Dir + '\tray-*.ico', False, True, False);
  DelTree(Dir + '\unins*.*', False, True, False);
  RemoveDir(Dir);
end;

// Keeps a Startup apps choice made in Windows for Zipline, such as turning it off.
procedure CarryOverStartupChoice;
var
  Choice: AnsiString;
begin
  if RegQueryBinaryValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#ZiplineName}', Choice) then
  begin
    RegWriteBinaryValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#ProductId}', Choice);
    RegDeleteValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#ZiplineName}');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    RemoveZiplineProgramFiles;
    CarryOverStartupChoice;
  end;
end;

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

function HasCredentialsUnder(const Prefix: String): Boolean;
var
  Count: DWORD;
  List: Longint;
begin
  Count := 0;
  List := 0;
  Result := CredEnumerate(Prefix + '*', 0, Count, List);
  if Result then
    CredFree(List);
  Result := Result and (Count > 0);
end;


function DataPath: String;
begin
  Result := ExpandConstant('{localappdata}\{#DataDir}');
end;

// Data a Zipline install left that Howl has not moved yet.
function ZiplineDataPath: String;
begin
  Result := ExpandConstant('{localappdata}\{#ZiplineDataDir}');
end;

procedure StopRunningApp;
var
  ResultCode, Waited: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'),
    '/F /IM "{#TrayExe}" /IM "{#CliExe}" /IM "{#ZiplineTrayExe}" /IM "{#ZiplineCliExe}" /FI "USERNAME eq ' + GetUserNameString + '"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Waited := 0;
  while ((FindWindowByClassName('{#TrayWindowClass}') <> 0) or
    (FindWindowByClassName('{#ZiplineTrayWindowClass}') <> 0)) and (Waited < 5000) do
  begin
    Sleep(100);
    Waited := Waited + 100;
  end;
  Sleep(500);
end;

function RemoveDataAt(const Path, CredentialPrefix: String): Boolean;
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + ExpandConstant('{app}\remove-user-data.ps1') +
    '" -DataDir "' + Path + '" -CredentialPrefix "' + CredentialPrefix + '"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if DirExists(Path) then
    DelTree(Path, True, True, True);
  Result := (ResultCode = 0) and not DirExists(Path);
end;

// Every location RemoveUserData deletes that holds something, one per line.
function DataLocations: String;
begin
  Result := '';
  if DirExists(DataPath) then
    Result := Result + DataPath + #13#10;
  if DirExists(ZiplineDataPath) then
    Result := Result + ZiplineDataPath + #13#10;
  if HasCredentialsUnder('{#CredentialPrefix}') then
    Result := Result + '{#CredentialPrefix}... entries in Windows Credential Manager' + #13#10;
  if HasCredentialsUnder('{#ZiplineCredentialPrefix}') then
    Result := Result + '{#ZiplineCredentialPrefix}... entries in Windows Credential Manager' + #13#10;
end;

procedure RemoveUserData;
begin
  if not RemoveDataAt(DataPath, '{#CredentialPrefix}') then
    SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveUserDataFailed'), [DataPath]), mbError, MB_OK, IDOK);
  if not RemoveDataAt(ZiplineDataPath, '{#ZiplineCredentialPrefix}') then
    SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveUserDataFailed'), [ZiplineDataPath]), mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningApp;
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Locations: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    StopRunningApp;
    Locations := DataLocations;
    if HasSwitch('/PURGEDATA') or
      ((Locations <> '') and
       (SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveUserData'), [Locations]),
          mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES)) then
      RemoveUserData;
  end;
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, StartupApprovedKey, '{#ProductId}');
end;
