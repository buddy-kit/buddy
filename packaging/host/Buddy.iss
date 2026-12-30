#ifndef Version
  #error Version is required
#endif
#ifndef Icon
  #error Icon is required
#endif
[Setup]
AppId={{B1E161A0-15D2-4FBC-84DB-7C6A19EF08BB}
AppName=Buddy
AppVersion={#Version}
DefaultDirName={localappdata}\Programs\Buddy Platform
DefaultGroupName=Buddy Platform
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=buddy-setup-{#Version}-x86_64
Compression=lzma2
SolidCompression=yes
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\buddy.ico
[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "buddy.exe"; Flags: ignoreversion
Source: "{#Icon}"; DestDir: "{app}"; DestName: "buddy.ico"; Flags: ignoreversion
[Icons]
Name: "{group}\Buddy"; Filename: "{app}\buddy.exe"; IconFilename: "{app}\buddy.ico"; IconIndex: 0
[Run]
Filename: "{app}\buddy.exe"; Description: "Open Buddy"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\buddy.exe"; Parameters: "--shutdown"; Flags: runhidden waituntilterminated skipifdoesntexist
