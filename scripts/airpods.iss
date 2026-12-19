[Setup]
AppId=AirPodsNativeWin
AppName=AirPods
AppVersion=0.4.0
DefaultDirName={autopf}\AirPodsWin
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir=..\target\installer
OutputBaseFilename=AirPods-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\airpods.exe
SetupMutex=AirPodsNativeSetup
AppMutex=Local\AirPodsNativeWinMutex
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "..\target\next\release\airpods.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\next\release\airpods-hci-service.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "service.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\crates\airpods-app\assets\NOTICE.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\AirPods"; Filename: "{app}\airpods.exe"

[UninstallDelete]
Type: files; Name: "{app}\airpods-rollback.bak"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AirPodsNativeWin"; ValueData: """{app}\airpods.exe"""; Flags: uninsdeletevalue; Check: EnableStartup

[Run]
Filename: "{app}\airpods.exe"; Flags: nowait runasoriginaluser

[Code]
var
  ServiceFailed: Boolean;

function GetCustomSetupExitCode(): Integer;
begin
  Result := 0;
  if ServiceFailed then Result := 10;
end;

function EnableStartup: Boolean;
begin
  Result := not RegKeyExists(HKLM,'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\AirPodsNativeWin_is1') or
    RegValueExists(HKCU,'Software\Microsoft\Windows\CurrentVersion\Run','AirPodsNativeWin');
end;

function ServiceAction(Script, Action: String): Boolean;
var
  Code: Integer;
  Output: TExecOutput;
  I: Integer;
begin
  Result := ExecAndCaptureOutput(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + Script + '" -Action ' + Action,
    ExpandConstant('{sys}'), SW_HIDE, ewWaitUntilTerminated, Code, Output) and (Code=0);
  for I := 0 to GetArrayLength(Output.StdOut)-1 do Log(Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr)-1 do Log(Output.StdErr[I]);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  ExtractTemporaryFile('service.ps1');
  Result := '';
  if not ServiceAction(ExpandConstant('{tmp}\service.ps1'),'Prepare') then
    Result := 'Stop the console proxy with Ctrl+C and check usbip-win2. See setup log.';
end;

procedure CurStepChanged(Step: TSetupStep);
var Action: String;
begin
  if Step=ssPostInstall then begin
    Action := 'Install';
    if ExpandConstant('{param:VERIFY|0}')='1' then Action := 'Verify';
    ServiceFailed := not ServiceAction(ExpandConstant('{app}\service.ps1'),Action);
    if ServiceFailed then
      SuppressibleMsgBox('Bluetooth service startup failed. See setup log and ProgramData\AirPodsWin\last-service-error.txt.',mbError,MB_OK,IDOK);
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := not CheckForMutexes('Local\AirPodsNativeWinMutex');
  if not Result then begin
    MsgBox('Exit AirPods from the system tray first.',mbError,MB_OK);
    exit;
  end;
  Result := ServiceAction(ExpandConstant('{app}\service.ps1'),'Remove');
  if not Result then
    MsgBox('Failed to restore native Bluetooth. The recovery tools were kept.',mbError,MB_OK);
end;
