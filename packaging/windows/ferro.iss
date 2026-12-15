; Ferro's Windows installer (Inno Setup 6). Packs the folder that
; scripts\bundle-windows.ps1 -Release makes:
;
;   .\scripts\bundle-windows.ps1 -Release
;   iscc /DAppVersion=0.1.0 packaging\windows\ferro.iss   ; → dist\ferro-0.1.0-windows-x64-setup.exe
;
; It installs under Program Files. Chromium runs some utilities in an
; AppContainer, which can read and run programs there (the folder grants
; ALL APPLICATION PACKAGES access); a folder unpacked from a zip elsewhere
; would not, which is why Ferro ships as an installer.

#ifndef AppVersion
  #error Pass the version: iscc /DAppVersion=0.1.0 ferro.iss
#endif

[Setup]
AppId={{24785994-A85F-43B4-90E3-6E47CD8D42D8}
AppName=Ferro
AppVersion={#AppVersion}
AppVerName=Ferro {#AppVersion}
AppPublisher=Ferro contributors
AppPublisherURL=https://github.com/Tanmaysarkar2002/RustBrowser
AppSupportURL=https://github.com/Tanmaysarkar2002/RustBrowser/issues
DefaultDirName={autopf}\Ferro
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\..\dist
OutputBaseFilename=ferro-{#AppVersion}-windows-x64-setup
SetupIconFile=..\..\apps\ferro\assets\ferro.ico
UninstallDisplayIcon={app}\ferro.exe
UninstallDisplayName=Ferro
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\dist\ferro-windows\*"; DestDir: "{app}"; Excludes: "*.pdb"; Flags: recursesubdirs ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Ferro"; Filename: "{app}\ferro.exe"
Name: "{autodesktop}\Ferro"; Filename: "{app}\ferro.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ferro.exe"; Description: "{cm:LaunchProgram,Ferro}"; Flags: nowait postinstall skipifsilent

; The profile (%LOCALAPPDATA%\Ferro) and the key in Credential Manager stay
; on uninstall, as other browsers' do.
