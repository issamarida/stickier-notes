; Windows installer, built with Inno Setup 6:
;   iscc /DAppVersion=0.1.0 /DBinary=..\..\target\release\sticky-note.exe packaging\windows\sticky-note.iss
; Installs for the current user by default (no administrator prompt), adds a Start menu entry,
; and offers a desktop shortcut and starting at login. Uninstalling keeps your notes, which live
; in %APPDATA%\sticky-note\notes.

#ifndef AppVersion
  #error Pass the version: /DAppVersion=x.y.z
#endif
#ifndef Binary
  #define Binary "..\..\target\release\sticky-note.exe"
#endif

[Setup]
; Never change AppId: Windows uses it to find an earlier install to upgrade.
AppId={{5BA503ED-85F6-4D6D-A230-0C8157493E64}
AppName=Sticky Note
AppVersion={#AppVersion}
AppVerName=Sticky Note {#AppVersion}
AppPublisher=issamarida
AppPublisherURL=https://github.com/issamarida/sticky-note
AppSupportURL=https://github.com/issamarida/sticky-note/issues
AppUpdatesURL=https://github.com/issamarida/sticky-note/releases
DefaultDirName={autopf}\Sticky Note
DefaultGroupName=Sticky Note
DisableProgramGroupPage=yes
DisableDirPage=auto
; Per user only: start at login and the uninstaller then always act on the user who installed
; it, never on an administrator account that approved a prompt.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=sticky-note-setup
SetupIconFile=..\icons\sticky-note.ico
UninstallDisplayIcon={app}\sticky-note.exe
UninstallDisplayName=Sticky Note
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
; On an upgrade, leave the options unticked, so it never turns start at login back on after
; `sticky-note autostart off`.
UsePreviousTasks=no
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "autostart"; Description: "Start Sticky Note when I sign in"; Flags: unchecked

[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "sticky-note.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\assets\fonts\Inter-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Sticky Note"; Filename: "{app}\sticky-note.exe"
Name: "{autodesktop}\Sticky Note"; Filename: "{app}\sticky-note.exe"; Tasks: desktopicon

[Registry]
; The same value `sticky-note autostart on|off` sets and removes.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Sticky Note"; ValueData: """{app}\sticky-note.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[UninstallRun]
; Removes the login entry even when it was turned on later with `sticky-note autostart on`.
Filename: "{app}\sticky-note.exe"; Parameters: "autostart off"; Flags: runhidden; RunOnceId: "RemoveAutostart"

[Run]
Filename: "{app}\sticky-note.exe"; Description: "Open Sticky Note"; Flags: nowait postinstall skipifsilent
