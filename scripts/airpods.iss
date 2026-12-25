[Setup]
AppId=AirPodsNativeWin
AppName=AirPods
UninstallDisplayName=AirPods Native for Windows
AppVersion={#AppBuildVersion}
AppPublisher=Gumko (Open Source)
AppPublisherURL=https://github.com/Gumko/airpods-native-win
AppSupportURL=https://github.com/Gumko/airpods-native-win/issues
AppUpdatesURL=https://github.com/Gumko/airpods-native-win/releases
VersionInfoVersion={#AppBuildVersion}.0
VersionInfoCompany=Gumko (Open Source)
VersionInfoDescription=AirPods Native for Windows Setup
VersionInfoProductName=AirPods Native for Windows
VersionInfoCopyright=MIT License
DefaultDirName={autopf}\AirPodsWin
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
OutputDir=..\target\installer
OutputBaseFilename=AirPods-Setup
Compression=zip
SolidCompression=no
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

[CustomMessages]
ru.ModePageTitle=Режим работы AirPods Native
ru.ModePageDesc=Выберите режим установки
ru.ModePageSub=Режим можно сменить позже, повторно запустив установщик.
ru.ModeFull=Полный режим Tier 1 (ANC, настройки H2, датчики уха < 50 мс, Studio) — нужен usbip-win2
ru.ModeBleOnly=Только BLE (заряд и попап кейса) — без usbip-win2 и без изменения драйвера Bluetooth
en.ModePageTitle=AirPods Native Mode
en.ModePageDesc=Choose how to install AirPods Native
en.ModePageSub=You can change the mode later by running setup again.
en.ModeFull=Full Tier 1 mode (ANC, H2 controls, < 50 ms ear sensors, Studio) — requires usbip-win2
en.ModeBleOnly=BLE-only mode (battery and case popup) — no usbip-win2, keeps native Bluetooth driver

#ifndef AppBinDir
  #define AppBinDir "..\target\next\release"
#endif

[Files]
Source: "{#AppBinDir}\airpods.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AppBinDir}\airpods-hci-service.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\crates\airpods-app\assets\NOTICE.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\AirPods"; Filename: "{app}\airpods.exe"

[UninstallDelete]
Type: files; Name: "{app}\airpods-rollback.bak"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "AirPodsNativeWin"; ValueData: """{app}\airpods.exe"""; Flags: uninsdeletevalue; Check: EnableStartup

[Run]
Filename: "{app}\airpods.exe"; Flags: nowait runasoriginaluser skipifsilent

[Code]
var
  ServiceFailed: Boolean;
  ServiceDetail: String;
  ModePage: TInputOptionWizardPage;

procedure InitializeWizard();
begin
  ModePage := CreateInputOptionPage(
    wpWelcome,
    CustomMessage('ModePageTitle'),
    CustomMessage('ModePageDesc'),
    CustomMessage('ModePageSub'),
    True,
    False
  );
  ModePage.Add(CustomMessage('ModeFull'));
  ModePage.Add(CustomMessage('ModeBleOnly'));
  if Lowercase(ExpandConstant('{param:MODE|full}')) = 'ble' then
    ModePage.SelectedValueIndex := 1
  else
    ModePage.SelectedValueIndex := 0;
end;

function IsBleOnlyMode(): Boolean;
begin
  Result := (Lowercase(ExpandConstant('{param:MODE|full}')) = 'ble') or
    ((ModePage <> nil) and (ModePage.SelectedValueIndex = 1));
end;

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

function RunServiceSetup(ExePath, Action: String): Boolean;
var
  Code: Integer;
  Output: TExecOutput;
  I: Integer;
begin
  ServiceDetail := '';
  Code := -1;
  Result := ExecAndCaptureOutput(ExePath, '--setup ' + Action,
    ExpandConstant('{sys}'), SW_HIDE, ewWaitUntilTerminated, Code, Output) and (Code=0);
  for I := 0 to GetArrayLength(Output.StdOut)-1 do Log(Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr)-1 do Log(Output.StdErr[I]);
  if not Result then begin
    if GetArrayLength(Output.StdErr)>0 then ServiceDetail := Output.StdErr[0];
    if (Action='install') and ((Code=20) or (Code=21) or (Code=22)) then begin
      if Code=22 then
        ServiceDetail := 'No supported USB Bluetooth adapter detected. Enable Bluetooth and run setup again for Tier 1.'
      else if Code=20 then
        ServiceDetail := 'MediaTek 13D3:3563 is not supported by Tier 1 (GitHub #1). The native Bluetooth driver was retained.'
      else
        ServiceDetail := 'usbip-win2 was not found. For Tier 1 install vadimgrn.usbip-win2 and run setup again.';
      if not WizardSilent() then
        SuppressibleMsgBox('AirPods installed in BLE battery mode.' + #13#10 + ServiceDetail, mbInformation, MB_OK, IDOK);
      Result := True;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\AirPodsHci') then begin
    ExtractTemporaryFile('airpods-hci-service.exe');
    if not RunServiceSetup(ExpandConstant('{tmp}\airpods-hci-service.exe'), 'prepare') then
      Result := 'Bluetooth preparation failed. See setup log.' + #13#10 + ServiceDetail;
  end;
end;

procedure CurStepChanged(Step: TSetupStep);
var Action: String;
begin
  if Step=ssPostInstall then begin
    if ExpandConstant('{param:VERIFY|0}')='1' then
      Action := 'verify'
    else if IsBleOnlyMode() then
      Action := 'ble-only'
    else
      Action := 'install';
    ServiceFailed := not RunServiceSetup(ExpandConstant('{app}\airpods-hci-service.exe'), Action);
    if ServiceFailed and (not WizardSilent()) then
      SuppressibleMsgBox('Bluetooth service startup failed. See setup log and ProgramData\AirPodsWin\last-service-error.txt.' + #13#10 + ServiceDetail,mbError,MB_OK,IDOK);
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := not CheckForMutexes('Local\AirPodsNativeWinMutex');
  if not Result then begin
    if not UninstallSilent() then
      SuppressibleMsgBox('Exit AirPods from the system tray first.',mbError,MB_OK,IDOK);
    exit;
  end;
  Result := RunServiceSetup(ExpandConstant('{app}\airpods-hci-service.exe'), 'remove');
  if (not Result) and (not UninstallSilent()) then
    SuppressibleMsgBox('Failed to restore native Bluetooth. The recovery tools were kept.',mbError,MB_OK,IDOK);
end;
