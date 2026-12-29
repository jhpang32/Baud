; Inno Setup 6 installer script for Baud (Windows x86_64 & ARM64)
;
; Invoked via scripts/package_windows_installer.ps1 or directly with ISCC.exe:
;   ISCC.exe /DAppVersion=0.2.0 /DNumericVersion=0.2.0.0 /DAppArch=x64 \
;            /DBinaryPath=target\release\Baud.exe /DRepoRoot=. \
;            /DOutputDir=dist /DOutputBaseFilename=Baud-0.2.0-windows-x86_64-setup \
;            scripts\baud.iss

#ifndef AppVersion
  #define AppVersion "0.2.0"
#endif
#ifndef NumericVersion
  #define NumericVersion "0.2.0.0"
#endif
#ifndef AppArch
  #define AppArch "x64"
#endif
#ifndef RepoRoot
  #define RepoRoot ".."
#endif
#ifndef BinaryPath
  #define BinaryPath RepoRoot + "\target\release\Baud.exe"
#endif
#ifndef OutputDir
  #define OutputDir RepoRoot + "\dist"
#endif

#if AppArch == "arm64"
  #define PlatformTag "windows-arm64"
  #define ArchSpec "arm64"
#else
  #define PlatformTag "windows-x86_64"
  #if VER >= 0x06030000
    #define ArchSpec "x64compatible"
  #else
    #define ArchSpec "x64"
  #endif
#endif

#ifndef OutputBaseFilename
  #define OutputBaseFilename "Baud-" + AppVersion + "-" + PlatformTag + "-setup"
#endif

#define HasChineseLang FileExists(CompilerPath + "Languages\ChineseSimplified.isl")

[Setup]
AppId={{7A9B4C2E-3D1F-4E8A-9B6C-5F2D1E8A3C7B}
AppName=Baud
AppVersion={#AppVersion}
AppVerName=Baud {#AppVersion}
AppPublisher=jhpang32
AppPublisherURL=https://github.com/jhpang32/Baud
AppSupportURL=https://github.com/jhpang32/Baud/issues
AppUpdatesURL=https://github.com/jhpang32/Baud/releases
VersionInfoVersion={#NumericVersion}
VersionInfoDescription=Baud Serial Port Debugging Workbench Setup
DefaultDirName={autopf}\Baud
DefaultGroupName=Baud
AllowNoIcons=yes
; Default to per-user install (%LOCALAPPDATA%\Programs\Baud) without UAC so the built-in
; self-updater works out of the box, while letting users switch to All Users in the wizard.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#ArchSpec}
ArchitecturesInstallIn64BitMode={#ArchSpec}
DisableProgramGroupPage=yes
LicenseFile={#RepoRoot}\LICENSE
SetupIconFile={#RepoRoot}\assets\baud.ico
UninstallDisplayIcon={app}\Baud.exe
UninstallDisplayName=Baud
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=yes
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
#if HasChineseLang
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[CustomMessages]
english.TaskDesktopIcon=Create a &desktop shortcut
english.TaskLogContextMenu=Add "Open with Baud" to .log file right-click menu
english.TaskAddToPath=Add Baud to PATH (allows running `baud` from terminal)
english.OpenWithBaud=Open with Baud
english.LaunchBaud=Launch Baud
#if HasChineseLang
chinesesimplified.TaskDesktopIcon=创建桌面快捷方式(&D)
chinesesimplified.TaskLogContextMenu=在 .log 文件右键菜单添加「使用 Baud 打开」
chinesesimplified.TaskAddToPath=将 Baud 添加到环境变量 PATH（支持在终端直接运行 baud）
chinesesimplified.OpenWithBaud=使用 Baud 打开
chinesesimplified.LaunchBaud=启动 Baud
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "logcontext"; Description: "{cm:TaskLogContextMenu}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "addtopath"; Description: "{cm:TaskAddToPath}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinaryPath}"; DestDir: "{app}"; DestName: "Baud.exe"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion

[UninstallDelete]
; Clean up any leftover backup binary created by the in-app self-updater.
Type: files; Name: "{app}\Baud.exe.old"
Type: files; Name: "{app}\baud.exe.old"

[Icons]
Name: "{autoprograms}\Baud"; Filename: "{app}\Baud.exe"; Comment: "High-performance multi-session serial port workbench"
Name: "{autodesktop}\Baud"; Filename: "{app}\Baud.exe"; Comment: "High-performance multi-session serial port workbench"; Tasks: desktopicon

[Registry]
; Register `Baud.exe` in App Paths so Win+R -> `baud` works even without editing PATH.
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\baud.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\Baud.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\baud.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"

; Add non-intrusive "Open with Baud" entry to `.log` context menu without hijacking default double-click editor.
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.log\shell\OpenWithBaud"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithBaud}"; Flags: uninsdeletekey; Tasks: logcontext
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.log\shell\OpenWithBaud"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\Baud.exe"",0"; Tasks: logcontext
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.log\shell\OpenWithBaud\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Baud.exe"" ""%1"""; Tasks: logcontext

[Run]
Filename: "{app}\Baud.exe"; Description: "{cm:LaunchBaud}"; Flags: nowait postinstall skipifsilent

[Code]
procedure GetEnvRegLocation(out RootKey: Integer; out SubKey: string);
begin
  if IsAdminInstallMode then
  begin
    RootKey := HKEY_LOCAL_MACHINE;
    SubKey := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  end
  else
  begin
    RootKey := HKEY_CURRENT_USER;
    SubKey := 'Environment';
  end;
end;

function NormalizePathSegment(const S: string): string;
begin
  Result := Lowercase(Trim(S));
  while (Length(Result) > 1) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

procedure AddDirToPath(const Dir: string);
var
  RootKey: Integer;
  SubKey, CurPath, NewPath, NormDir, Seg: string;
  P: Integer;
  Remaining: string;
begin
  GetEnvRegLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurPath) then
    CurPath := '';

  NormDir := NormalizePathSegment(Dir);
  Remaining := CurPath;
  while Remaining <> '' do
  begin
    P := Pos(';', Remaining);
    if P = 0 then
    begin
      Seg := Remaining;
      Remaining := '';
    end
    else
    begin
      Seg := Copy(Remaining, 1, P - 1);
      Delete(Remaining, 1, P);
    end;
    if NormalizePathSegment(Seg) = NormDir then
      Exit;
  end;

  if (CurPath <> '') and (CurPath[Length(CurPath)] <> ';') then
    NewPath := CurPath + ';' + Dir
  else
    NewPath := CurPath + Dir;

  RegWriteExpandStringValue(RootKey, SubKey, 'Path', NewPath);
end;

procedure RemoveDirFromPath(const Dir: string);
var
  RootKey: Integer;
  SubKey, CurPath, NewPath, NormDir, Seg, Remaining: string;
  P: Integer;
  Found: Boolean;
begin
  GetEnvRegLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurPath) then
    Exit;

  NormDir := NormalizePathSegment(Dir);
  NewPath := '';
  Remaining := CurPath;
  Found := False;
  while Remaining <> '' do
  begin
    P := Pos(';', Remaining);
    if P = 0 then
    begin
      Seg := Remaining;
      Remaining := '';
    end
    else
    begin
      Seg := Copy(Remaining, 1, P - 1);
      Delete(Remaining, 1, P);
    end;

    if NormalizePathSegment(Seg) = NormDir then
      Found := True
    else if Trim(Seg) <> '' then
    begin
      if NewPath <> '' then
        NewPath := NewPath + ';' + Seg
      else
        NewPath := Seg;
    end;
  end;

  if not Found then
    Exit;

  if (NewPath = '') and (not IsAdminInstallMode) then
    RegDeleteValue(RootKey, SubKey, 'Path')
  else
    RegWriteExpandStringValue(RootKey, SubKey, 'Path', NewPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('addtopath') then
      AddDirToPath(ExpandConstant('{app}'))
    else
      RemoveDirFromPath(ExpandConstant('{app}'));
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveDirFromPath(ExpandConstant('{app}'));
end;
