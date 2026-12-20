#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef StageDir
  #error StageDir is required
#endif
#ifndef OutputDir
  #error OutputDir is required
#endif

[Setup]
AppId={{CCC74F56-1266-4D16-B194-6D9A96E14BE9}
AppName=TurboCull
AppVersion={#AppVersion}
AppPublisher=ratdon
AppPublisherURL=https://github.com/ratdon/TurboCull
DefaultDirName={commonpf}\TurboCull
DefaultGroupName=TurboCull
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile={#StageDir}\TurboCull.ico
UninstallDisplayIcon={app}\TurboCull.exe
OutputDir={#OutputDir}
OutputBaseFilename=turbocull-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\TurboCull"; Filename: "{app}\TurboCull.exe"; WorkingDir: "{app}"
Name: "{commondesktop}\TurboCull"; Filename: "{app}\TurboCull.exe"; WorkingDir: "{app}"; Tasks: desktopicon
