; The installer. build.ps1 builds the files and compiles this with their paths.

#ifndef Version
  #error Run build.ps1, which passes Version, Program and Camera.
#endif
#ifdef Arm64
  #define Architecture "arm64"
  #define CameraCheck "IsArm64"
#else
  #define Architecture "x64compatible"
  #define CameraCheck "not IsArm64"
#endif

[Setup]
AppId={{6E1B8C52-0C0B-4C0E-9A3B-5E0B7C0D3F41}
AppName=Rizzy Deck
AppVersion={#Version}
VersionInfoVersion={#Version}
OutputBaseFilename=rizzy-deck-{#Version}-{#Architecture}-setup
; Windows 10 2004, which process loopback needs.
MinVersion=10.0.19041
ArchitecturesAllowed={#Architecture}
ArchitecturesInstallIn64BitMode={#Architecture}
; The camera service of Windows cannot read the folders of a user, and registering the camera takes
; an administrator.
PrivilegesRequired=admin
DefaultDirName={autopf}\rizzy-deck
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\rizzy-deck.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Files]
Source: "{#Program}"; DestDir: "{app}"; DestName: "rizzy-deck.exe"; Flags: ignoreversion
; Registered with regsvr32, and unregistered when it is uninstalled. Only Windows 11 makes a camera
; from it. A Windows without Media Foundation refuses it, which is no reason to stop: the program says
; so on its page. The service may still have the old one open. On ARM the service cannot load the x64
; one.
Source: "{#Camera}"; DestDir: "{app}"; DestName: "rizzy_deck_camera_source.dll"; \
  MinVersion: 10.0.22000; \
  Check: {#CameraCheck}; \
  Flags: ignoreversion regserver noregerror restartreplace uninsrestartdelete
; The names and aliases in the emoji picker, and what recognizes texts typed in the wrong keyboard layout,
; are under these, which ask to come along.
Source: "..\..\crates\deck-emoji\data\LICENSE-UNICODE.txt"; DestDir: "{app}\licenses"; \
  DestName: "emoji-unicode.txt"; Flags: ignoreversion
Source: "..\..\crates\deck-emoji\data\LICENSE-ALIASES.txt"; DestDir: "{app}\licenses"; \
  DestName: "emoji-aliases.txt"; Flags: ignoreversion
Source: "..\..\crates\deck-layout\data\LICENSE-TATOEBA.txt"; DestDir: "{app}\licenses"; \
  DestName: "layout-tatoeba.txt"; Flags: ignoreversion
Source: "..\..\crates\deck-layout\data\LICENSE-XKB.txt"; DestDir: "{app}\licenses"; \
  DestName: "layout-xkb.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Rizzy Deck"; Filename: "{app}\rizzy-deck.exe"

[Run]
; As the user and not as the administrator that installs: a program of an administrator is not reached
; by the drag and drop of others.
Filename: "{app}\rizzy-deck.exe"; Description: "{cm:LaunchProgram,Rizzy Deck}"; \
  Flags: nowait postinstall skipifsilent runasoriginaluser
