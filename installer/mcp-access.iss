; Inno Setup script for MCP Access (per-user install, no admin rights needed).
; Build: scripts\build-installer.ps1   ->   dist\mcp-access-setup-<version>.exe

#define AppName "MCP Access"
#define AppExe  "mcp-access.exe"
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
AppId={{2C9C8D48-824C-4675-A5A1-02D30C158C09}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=MCP Access
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=mcp-access-setup-{#AppVersion}
Compression=lzma2/ultra
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\{#AppExe}
SetupIconFile=..\assets\icon.ico
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start MCP Access automatically when Windows starts"; GroupDescription: "Background:"
Name: "autostart\tunnel"; Description: "Also start the MCP tunnel automatically (the public link for Claude.ai)"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
; Record the wizard choices (config file + Windows start-up entry) before the app is launched.
Filename: "{app}\{#AppExe}"; Parameters: "{code:StartupArguments}"; Flags: runhidden waituntilterminated
Filename: "{app}\{#AppExe}"; Description: "Launch {#AppName} now"; Flags: nowait postinstall skipifsilent

[Code]
procedure StopApp();
var
  ResultCode: Integer;
begin
  { The tray app has no window, so close it (and its ngrok child) by name. }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /T /IM {#AppExe}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function StartupArguments(Param: String): String;
var
  AutoStart, StartTunnel: String;
begin
  AutoStart := 'off';
  StartTunnel := 'off';
  if WizardIsTaskSelected('autostart') then AutoStart := 'on';
  if WizardIsTaskSelected('autostart\tunnel') then StartTunnel := 'on';
  Result := '--autostart=' + AutoStart + ' --start-tunnel=' + StartTunnel;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopApp();
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  StopApp();
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { The app created this Windows start-up entry, so remove it with the program. }
  if CurUninstallStep = usUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'mcp-access');
end;
