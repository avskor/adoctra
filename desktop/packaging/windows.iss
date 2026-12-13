[Setup]
AppId=io.github.avskor.adoctra
AppName=Adoctra
AppVersion={#Version}
AppPublisher=Adoctra
AppPublisherURL=https://github.com/avskor/adoctra
DefaultDirName={localappdata}\Programs\Adoctra
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\adoctra-desktop.exe
Compression=lzma2
SolidCompression=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Files]
Source: "{#Stage}\adoctra-desktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Adoctra"; Filename: "{app}\adoctra-desktop.exe"
