; Inno Setup script for disktree's Windows installer. Build it with build-installer.ps1
; (next to this file), which passes the version and the folder holding the release exes:
;   ISCC.exe /DAppVersion=0.2.3 /DDistDir=..\..\target\dist /DOutDir=..\..\target\dist disktree.iss
;
; Installs for the current user only (no admin, %LOCALAPPDATA%\Programs\disktree). There is
; no all-users mode on purpose: two install modes can share one folder and uninstall log, and
; disktree asks for admin itself when a scan needs it. Adds a Start menu entry, an optional
; desktop shortcut and an uninstall entry in Settings > Apps. Settings in %APPDATA%\disktree
; are left alone on uninstall; the "Scan with disktree" Explorer menu is removed only when it
; starts this install's exe.

#if Ver < EncodeVer(6, 3, 0)
  #error Inno Setup 6.3 or newer is needed (x64compatible)
#endif
#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z (build-installer.ps1 does)
#endif
#ifndef DistDir
  #define DistDir "..\..\target\dist"
#endif
#ifndef OutDir
  #define OutDir DistDir
#endif

[Setup]
AppId={{E0CDAF75-6CA9-422E-AFB2-AA080C83F3D0}
AppName=disktree
AppVersion={#AppVersion}
AppVerName=disktree {#AppVersion}
AppPublisher=the disktree authors
AppPublisherURL=https://github.com/tneohcl/disktree
AppSupportURL=https://github.com/tneohcl/disktree/issues
AppUpdatesURL=https://github.com/tneohcl/disktree/releases
DefaultDirName={autopf}\disktree
DefaultGroupName=disktree
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
SetupIconFile=..\..\assets\disktree.ico
UninstallDisplayIcon={app}\disktree.exe
UninstallDisplayName=disktree
OutputDir={#OutDir}
OutputBaseFilename=disktree-{#AppVersion}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#DistDir}\disktree.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\disktree-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\disktree"; Filename: "{app}\disktree.exe"; Comment: "Disk space analyser"
Name: "{autodesktop}\disktree"; Filename: "{app}\disktree.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\disktree.exe"; Description: "{cm:LaunchProgram,disktree}"; Flags: nowait postinstall skipifsilent

[Code]
// Before copying anything, make sure neither exe is in use (Restart Manager cannot close a
// copy running in another session), so an upgrade never leaves one old and one new exe.
function FileLocked(const Path: String): Boolean;
var
  S: TFileStream;
begin
  Result := False;
  if not FileExists(Path) then Exit;
  // A running exe can be renamed but not opened for writing.
  try
    S := TFileStream.Create(Path, fmOpenReadWrite or fmShareExclusive);
    S.Free;
  except
    Result := True;
  end;
end;

function LockedFiles(const Dir: String): String;
begin
  Result := '';
  if FileLocked(Dir + '\disktree.exe') then Result := Result + #13#10 + '  disktree.exe';
  if FileLocked(Dir + '\disktree-cli.exe') then Result := Result + #13#10 + '  disktree-cli.exe';
end;

// Where the registered install is, if any: one uninstall entry per user (fixed AppId).
function PreviousInstallDir(): String;
begin
  Result := '';
  if RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{E0CDAF75-6CA9-422E-AFB2-AA080C83F3D0}_is1', 'Inno Setup: App Path', Result) then
    Result := RemoveBackslashUnlessRoot(Result);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Locked, Prev: String;
begin
  Result := '';
  // An upgrade must go to the registered folder (/DIR elsewhere would leave a second copy
  // whose uninstaller could remove the new copy's Settings entry).
  Prev := PreviousInstallDir();
  if (Prev <> '') and FileExists(Prev + '\disktree.exe') and (CompareText(Prev, RemoveBackslashUnlessRoot(ExpandConstant('{app}'))) <> 0) then
  begin
    Result := 'disktree is already installed in:' + #13#10 + '  ' + Prev + #13#10#13#10 + 'Uninstall it first (Settings > Apps) to install it somewhere else.';
    Exit;
  end;
  Locked := LockedFiles(ExpandConstant('{app}'));
  if Locked <> '' then
    Result := 'disktree is still running and these files are in use:' + Locked + #13#10#13#10 + 'Close every disktree window, then run Setup again.';
end;

// Same check before uninstalling, so a running disktree is never left behind without
// its shortcuts and Settings entry.
function InitializeUninstall(): Boolean;
var
  Locked: String;
begin
  Result := True;
  Locked := LockedFiles(ExpandConstant('{app}'));
  if Locked <> '' then
  begin
    SuppressibleMsgBox('disktree is still running and these files are in use:' + Locked + #13#10#13#10 + 'Close every disktree window, then uninstall again.', mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

// The app's "Scan with disktree" Explorer menu (Options) lives under HKCU. Remove a key only
// when its command starts this install's exe (`"exe" "%1"`), so a menu set up by another
// copy of disktree keeps working.
procedure RemoveMenuKeyIfOurs(const Key: String);
var
  Cmd, Exe: String;
  P: Integer;
begin
  if not RegQueryStringValue(HKCU, Key + '\command', '', Cmd) then Exit;
  Exe := Trim(Cmd);
  if Copy(Exe, 1, 1) = '"' then
  begin
    Delete(Exe, 1, 1);
    P := Pos('"', Exe);
    if P > 0 then Exe := Copy(Exe, 1, P - 1);
  end;
  if CompareText(Exe, ExpandConstant('{app}\disktree.exe')) = 0 then
    RegDeleteKeyIncludingSubkeys(HKCU, Key);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveMenuKeyIfOurs('Software\Classes\Directory\shell\disktree');
    RemoveMenuKeyIfOurs('Software\Classes\Directory\Background\shell\disktree');
    RemoveMenuKeyIfOurs('Software\Classes\Drive\shell\disktree');
  end;
end;
