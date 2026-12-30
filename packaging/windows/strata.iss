#ifndef AppVersion
#error AppVersion must be passed from Cargo.toml
#endif
#ifndef StageDir
#error StageDir must point to the Windows package staging directory
#endif
#ifndef OutputDir
#error OutputDir must be passed by the packaging job
#endif

[Setup]
AppId={{8DF4CC0D-48B8-4B92-AC57-F1B0C7BA35D1}
AppName=Strata
AppVersion={#AppVersion}
AppVerName=Strata {#AppVersion}
AppPublisher=Quang-APP
AppPublisherURL=https://github.com/Quang-APP/strata
AppSupportURL=https://github.com/Quang-APP/strata/issues
AppUpdatesURL=https://github.com/Quang-APP/strata/releases/latest
DefaultDirName={localappdata}\Programs\Strata
DefaultGroupName=Strata
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.18362
UninstallDisplayIcon={app}\strata.exe
UninstallDisplayName=Strata
SetupIconFile=strata.ico
OutputDir={#OutputDir}
OutputBaseFilename=strata-{#AppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
; No startup registration on install; tray remains an explicit in-app choice.

[Files]
Source: "{#StageDir}\strata.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\fonts\*"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Strata"; Filename: "{app}\strata.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\strata.exe"; Description: "Open Strata"; Flags: nowait postinstall skipifsilent unchecked

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  AppExe: String;
  ResultCode: Integer;
begin
  { This runs after the user has confirmed uninstallation. Do not call
    --forget: it deletes preferences and history. }
  if CurUninstallStep = usUninstall then
  begin
    AppExe := ExpandConstant('{app}\strata.exe');
    if FileExists(AppExe) then
    begin
      if (not Exec(AppExe, '--prepare-uninstall', ExpandConstant('{app}'), SW_HIDE,
          ewWaitUntilTerminated, ResultCode)) or (ResultCode <> 0) then
      begin
        Log('Strata background cleanup could not be fully verified.');
        SuppressibleMsgBox('A Strata background registration could not be verified. It was left alone rather than changing an unrelated task. Your settings and history are preserved.',
          mbInformation, MB_OK, IDOK);
      end;
    end;
  end;
end;
