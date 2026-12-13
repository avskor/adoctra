[Setup]
AppId=io.github.avskor.adoctra
AppName=Adoctra
SetupIconFile=..\assets\adoctra.ico
ChangesAssociations=yes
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

[Registry]
Root: HKCU; Subkey: "Software\Classes\Adoctra.AsciiDoc"; ValueType: string; ValueData: "AsciiDoc"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Adoctra.AsciiDoc\DefaultIcon"; ValueType: string; ValueData: """{app}\adoctra-desktop.exe"",0"
Root: HKCU; Subkey: "Software\Classes\Adoctra.AsciiDoc\shell\open\command"; ValueType: string; ValueData: """{app}\adoctra-desktop.exe"" -- ""%1"""
Root: HKCU; Subkey: "Software\Classes\.adoc\OpenWithProgids"; ValueType: string; ValueName: "Adoctra.AsciiDoc"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty
