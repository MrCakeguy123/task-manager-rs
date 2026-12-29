; Setup for Task Manager RS. build.ps1 -Setup compiles it.
; The folder is fixed: the elevated parts only ever run from Program Files.

#ifndef Version
  #error Pass /DVersion=x.y.z
#endif

[Setup]
AppId={{6E6B1C5D-0B7C-4E0B-9C55-6B1E0F0A7B52}
AppName=Task Manager RS
AppVersion={#Version}
AppVerName=Task Manager RS {#Version}
AppPublisher=MrCakeguy123
AppPublisherURL=https://github.com/MrCakeguy123/task-manager-rs
AppSupportURL=https://github.com/MrCakeguy123/task-manager-rs/issues
AppUpdatesURL=https://github.com/MrCakeguy123/task-manager-rs/releases
VersionInfoVersion={#Version}
DefaultDirName={autopf}\Task Manager RS
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=yes
DisableReadyPage=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.22000
CloseApplications=no
RestartApplications=no
LicenseFile=..\LICENSE
OutputDir=..\out
OutputBaseFilename=TaskManagerRS-{#Version}-setup
SetupIconFile=..\assets\app.ico
UninstallDisplayIcon={app}\TaskManager.exe
UninstallDisplayName=Task Manager RS
WizardStyle=modern dynamic
Compression=lzma2/max
SolidCompression=yes

[Tasks]
; Asked once. Later both have their switch on the Settings page, and an update leaves them as they are.
Name: replace; Description: "Open with Ctrl+Shift+Esc, in place of the Windows Task Manager"; Flags: unchecked; Check: FirstTime
Name: sensors; Description: "CPU and motherboard sensors (installs the PawnIO driver)"; Flags: unchecked; Check: FirstTime
Name: desktop; Description: "Shortcut on the desktop"; Flags: unchecked; Check: FirstTime

[InstallDelete]
Type: files; Name: "{app}\*.old"
Type: files; Name: "{app}\*.new"

[Files]
Source: "..\dist\TaskManager.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\taskmgr-helper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\PawnIO_setup.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\License.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\PawnIO-license.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\Third-party.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Task Manager RS"; Filename: "{app}\TaskManager.exe"; AppUserModelID: "TaskManagerRS"
Name: "{autodesktop}\Task Manager RS"; Filename: "{app}\TaskManager.exe"; AppUserModelID: "TaskManagerRS"; Tasks: desktop

[Run]
Filename: "{app}\taskmgr-helper.exe"; Parameters: "replace on"; Tasks: replace; StatusMsg: "Setting up Ctrl+Shift+Esc"
Filename: "{app}\taskmgr-helper.exe"; Parameters: "sensors on"; Tasks: sensors; StatusMsg: "Installing the sensor driver"
Filename: "{app}\TaskManager.exe"; Description: "Open Task Manager RS"; Flags: nowait postinstall skipifsilent runasoriginaluser
; An update started from the app opens it again.
Filename: "{app}\TaskManager.exe"; Flags: nowait runasoriginaluser; Check: Reopen

[UninstallDelete]
; Setup itself only removes folders that it made.
Type: dirifempty; Name: "{app}"

[Code]
const
  Hijack = 'SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe';

var
  WasThere: Boolean;
  Done: Boolean;

function InitializeSetup(): Boolean;
begin
  WasThere := FileExists(ExpandConstant('{autopf}\Task Manager RS\TaskManager.exe'));
  Result := True;
end;

function FirstTime(): Boolean;
begin
  Result := not WasThere;
end;

function Reopen(): Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:reopen|0}') = '1');
end;

{ Closes the running app and the sensor helper, so that their files can be replaced. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  ExtractTemporaryFile('taskmgr-helper.exe');
  if not Exec(ExpandConstant('{tmp}\taskmgr-helper.exe'), 'close', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    Result := 'Task Manager RS is still running. Close it and try again.';
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if Step = ssPostInstall then
    Done := True;
end;

{ An update that failed must not leave the app closed. }
procedure DeinitializeSetup();
var
  Code: Integer;
begin
  if not Done and Reopen and WasThere then
    ExecAsOriginalUser(ExpandConstant('{autopf}\Task Manager RS\TaskManager.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
  Value: String;
  Data: String;
  Users: TArrayOfString;
  I: Integer;
begin
  if Step = usUninstall then
  begin
    Exec(ExpandConstant('{app}\taskmgr-helper.exe'), 'remove', '', SW_HIDE, ewWaitUntilTerminated, Code);
    { Ctrl+Shift+Esc must never point to a program that is gone. }
    if RegQueryStringValue(HKLM64, Hijack, 'Debugger', Value) and (Pos('\task manager rs\taskmanager.exe', Lowercase(Value)) > 0) then
      RegDeleteValue(HKLM64, Hijack, 'Debugger');
  end;
  if Step = usPostUninstall then
  begin
    { For everybody who is signed in: the rights may come from another account. }
    if RegGetSubkeyNames(HKU, '', Users) then
      for I := 0 to GetArrayLength(Users) - 1 do
      begin
        RegDeleteValue(HKU, Users[I] + '\Software\Microsoft\Windows\CurrentVersion\Run', 'TaskManagerRS');
        RegDeleteKeyIncludingSubkeys(HKU, Users[I] + '\Software\Classes\AppUserModelId\TaskManagerRS');
      end;
    Data := ExpandConstant('{localappdata}\taskmgr-rs');
    if DirExists(Data) and not UninstallSilent then
      if MsgBox('Also delete the settings and the recorded history?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(Data, True, True, True);
  end;
end;
