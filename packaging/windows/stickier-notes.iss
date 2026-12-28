; Windows installer, built with Inno Setup 6:
;   iscc /DAppVersion=0.1.0 /DBinary=..\..\target\release\stickier-notes.exe packaging\windows\stickier-notes.iss
; Installs for the current user by default (no administrator prompt), adds a Start menu entry,
; and offers a desktop shortcut and starting at login. Uninstalling keeps your notes, which live
; in %APPDATA%\stickier-notes\notes.

#ifndef AppVersion
  #error Pass the version: /DAppVersion=x.y.z
#endif
#ifndef Binary
  #define Binary "..\..\target\release\stickier-notes.exe"
#endif

[Setup]
; Never change AppId: Windows uses it to find an earlier install to upgrade.
AppId={{5BA503ED-85F6-4D6D-A230-0C8157493E64}
AppName=Stickier Notes
AppVersion={#AppVersion}
AppVerName=Stickier Notes {#AppVersion}
AppPublisher=issamarida
AppPublisherURL=https://github.com/issamarida/stickier-notes
AppSupportURL=https://github.com/issamarida/stickier-notes/issues
AppUpdatesURL=https://github.com/issamarida/stickier-notes/releases
DefaultDirName={autopf}\Stickier Notes
DefaultGroupName=Stickier Notes
DisableProgramGroupPage=yes
DisableDirPage=auto
; Per user only: start at login and the uninstaller then always act on the user who installed
; it, never on an administrator account that approved a prompt.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=stickier-notes-setup
SetupIconFile=..\icons\stickier-notes.ico
UninstallDisplayIcon={app}\stickier-notes.exe
UninstallDisplayName=Stickier Notes
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
; On an upgrade, leave the options unticked, so it never turns start at login back on after
; `stickier-notes autostart off`.
UsePreviousTasks=no
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "autostart"; Description: "Start Stickier Notes when I sign in"; Flags: unchecked

[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "stickier-notes.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\assets\fonts\Inter-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\fonts\Kalam-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Stickier Notes"; Filename: "{app}\stickier-notes.exe"
Name: "{autodesktop}\Stickier Notes"; Filename: "{app}\stickier-notes.exe"; Tasks: desktopicon

[Registry]
; The same value `stickier-notes autostart on|off` sets and removes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Stickier Notes"; ValueData: """{app}\stickier-notes.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[UninstallRun]
; Removes the login entry even when it was turned on later with `stickier-notes autostart on`.
Filename: "{app}\stickier-notes.exe"; Parameters: "autostart off"; Flags: runhidden; RunOnceId: "RemoveAutostart"

[Run]
Filename: "{app}\stickier-notes.exe"; Description: "Open Stickier Notes"; Flags: nowait postinstall skipifsilent
