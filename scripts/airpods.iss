[Setup]
AppId=AirPodsNativeWin
AppName=AirPods
AppVersion={#AppBuildVersion}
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

#ifndef AppBinDir
  #define AppBinDir "..\target\next\release"
#endif

[Files]
Source: "{#AppBinDir}\airpods.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppBinDir}\airpods-hci-service.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "service.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "aap-proxy-common.ps1"; DestDir: "{app}"; Flags: ignoreversion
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
  ServiceDetail: String;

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
  ServiceDetail := '';
  Code := -1;
  Result := ExecAndCaptureOutput(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -File "' + Script + '" -Action ' + Action,
    ExpandConstant('{sys}'), SW_HIDE, ewWaitUntilTerminated, Code, Output) and (Code=0);
  for I := 0 to GetArrayLength(Output.StdOut)-1 do Log(Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr)-1 do Log(Output.StdErr[I]);
  if not Result then begin
    if GetArrayLength(Output.StdErr)>0 then ServiceDetail := Output.StdErr[0];
    if (Action='Install') and ((Code=20) or (Code=21) or (Code=22)) then begin
      if Code=22 then
        ServiceDetail := 'No supported USB Bluetooth adapter detected. Enable Bluetooth and run setup again for Tier 1.'
      else if Code=20 then
        ServiceDetail := 'MediaTek 13D3:3563 is not supported by Tier 1 (GitHub #1). The native Bluetooth driver was retained.'
      else
        ServiceDetail := 'usbip-win2 was not found. For Tier 1 install vadimgrn.usbip-win2 and run setup again.';
      SuppressibleMsgBox('AirPods installed in BLE battery mode.' + #13#10 + ServiceDetail, mbInformation, MB_OK, IDOK);
      Result := True;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  ExtractTemporaryFile('service.ps1');
  ExtractTemporaryFile('aap-proxy-common.ps1');
  Result := '';
  if not ServiceAction(ExpandConstant('{tmp}\service.ps1'),'Prepare') then
    Result := 'Bluetooth preparation failed. See setup log.' + #13#10 + ServiceDetail;
end;

procedure CurStepChanged(Step: TSetupStep);
var Action: String;
begin
  if Step=ssPostInstall then begin
    Action := 'Install';
    if ExpandConstant('{param:VERIFY|0}')='1' then Action := 'Verify';
    ServiceFailed := not ServiceAction(ExpandConstant('{app}\service.ps1'),Action);
    if ServiceFailed then
      SuppressibleMsgBox('Bluetooth service startup failed. See setup log and ProgramData\AirPodsWin\last-service-error.txt.' + #13#10 + ServiceDetail,mbError,MB_OK,IDOK);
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
