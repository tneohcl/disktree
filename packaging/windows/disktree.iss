; Inno Setup script for disktree's Windows installer. Build it with build-installer.ps1
; (next to this file), which passes the version and the folder holding the release exes:
;   ISCC.exe /DAppVersion=0.2.3 /DDistDir=..\..\target\dist /DOutDir=..\..\target\dist disktree.iss
;
; Installs for the current user by default (no admin, %LOCALAPPDATA%\Programs\disktree);
; the first page offers "all users" (Program Files, needs admin). Adds a Start menu entry,
; an optional desktop shortcut and an uninstall entry in Settings > Apps. Settings in
; %APPDATA%\disktree are left alone on uninstall; the "Scan with disktree" Explorer menu
; the app can add is removed.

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
PrivilegesRequiredOverridesAllowed=dialog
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
// The app's own "Scan with disktree" Explorer menu (Options) lives under HKCU and points at
// this exe; take it out on uninstall so Explorer does not keep a dead entry.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\disktree');
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\Background\shell\disktree');
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Drive\shell\disktree');
  end;
end;
