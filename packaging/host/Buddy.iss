#ifndef Version
  #error Version is required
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
UninstallDisplayIcon={app}\buddy.exe
[Files]
Source: "{#Binary}"; DestDir: "{app}"; DestName: "buddy.exe"; Flags: ignoreversion
[Icons]
Name: "{group}\Buddy"; Filename: "{app}\buddy.exe"
[Run]
Filename: "{app}\buddy.exe"; Description: "Open Buddy"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\buddy.exe"; Parameters: "--shutdown"; Flags: runhidden waituntilterminated skipifdoesntexist
