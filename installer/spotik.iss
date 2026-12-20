#define MyAppName "Spotik"
#ifndef MyAppVersion
  #define MyAppVersion "0.13.0"
#endif
#define MyAppPublisher "whhiitee"
#define MyAppURL "https://github.com/whhiitee/spotik"
#define MyAppExeName "spotik.exe"

[Setup]
AppId={{8F3B6D2C-4E19-4B8A-9C71-2D5E0F1A3B4C}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
UninstallDisplayName={#MyAppName} {#MyAppVersion}
UninstallDisplayIcon={app}\{#MyAppExeName}

; Windows 10 1809+ / Windows 11 (required for DX12/wgpu and modern DWM APIs)
MinVersion=10.0.17763
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

; Per-user install by default: zero UAC prompts for install or auto-updates
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
UsePreviousAppDir=yes
UsePreviousTasks=yes
UsePreviousGroup=yes

; Output & compression
OutputDir=..\dist
OutputBaseFilename=Spotik-Setup-{#MyAppVersion}-x64
Compression=lzma2/ultra64
SolidCompression=yes
SetupIconFile=..\assets\spotik.ico

; Branded modern Windows 11 dark wizard appearance
WizardStyle=modern dark
WizardSizePercent=112
WizardImageFile=wizard_banner.bmp,wizard_banner_2x.bmp
WizardSmallImageFile=wizard_small.png
WizardImageStretch=yes
DisableWelcomePage=no
DisableDirPage=auto
DirExistsWarning=no
DisableProgramGroupPage=yes
DisableReadyPage=no
LanguageDetectionMethod=uilanguage
ShowLanguageDialog=auto

; Seamless silent upgrades for the in-app auto-updater
CloseApplications=force
CloseApplicationsFilter=spotik.exe,soloist.exe
RestartApplications=yes

; File version metadata
VersionInfoVersion={#MyAppVersion}
VersionInfoProductName={#MyAppName}
VersionInfoProductVersion={#MyAppVersion}
VersionInfoCompany={#MyAppPublisher}
VersionInfoCopyright=Copyright (C) 2026 {#MyAppPublisher}
VersionInfoDescription={#MyAppName} — быстрый клиент Spotify для Windows 11

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
russian.WelcomeLabel1=Добро пожаловать в установку [name]!
russian.WelcomeLabel2=Этот мастер установит [name/ver] — быстрый и минималистичный клиент Spotify и локальной музыки для Windows 11.%n%n• Spotify Soloist (Lossless 24-bit) и Spotify Connect%n• Локальные файлы, 10-полосный эквалайзер и синхронные тексты%n• Автоматические обновления прямо внутри приложения%n%nРекомендуется закрыть Spotik перед продолжением.
russian.FinishedHeadingLabel=Spotik готов к работе!
russian.FinishedLabelNoIcons=Установка [name] успешно завершена.
russian.FinishedLabel=Установка [name] успешно завершена. Подключить аккаунт и скачать Spotify Soloist можно за минуту через встроенный «Мастер настройки».
english.WelcomeLabel1=Welcome to [name] Setup!
english.WelcomeLabel2=This will install [name/ver] — a fast, minimalist Spotify & local music client for Windows 11.%n%n• Spotify Soloist (Lossless 24-bit) & Spotify Connect%n• Local music library, 10-band EQ & synced lyrics%n• Seamless in-app auto-updates%n%nPlease close Spotik before continuing.
english.FinishedHeadingLabel=Spotik is ready!
english.FinishedLabel=Setup has finished installing [name]. You can sign in and set up Spotify Soloist in one click using the built-in Setup Wizard.

[CustomMessages]
russian.AutostartTask=Запускать Spotik автоматически при входе в Windows
russian.StartupGroup=Поведение при запуске:
russian.LaunchAfterInstall=Запустить Spotik сейчас
russian.RemoveUserDataPrompt=Удалить также сохранённые настройки, кэш обложек/текстов и данные Spotify Soloist?%n%n(Выберите «Нет», если планируете установить Spotik снова.)
english.AutostartTask=Launch Spotik automatically when Windows starts
english.StartupGroup=Startup options:
english.LaunchAfterInstall=Launch Spotik now
english.RemoveUserDataPrompt=Also delete saved settings, artwork/lyrics cache, and Spotify Soloist data?%n%n(Choose No if you plan to reinstall Spotik later.)

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "{cm:AutostartTask}"; GroupDescription: "{cm:StartupGroup}"; Flags: unchecked

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppExeName}"; AppUserModelID: "whhiitee.Spotik"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\{#MyAppExeName}"; AppUserModelID: "whhiitee.Spotik"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Spotik"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchAfterInstall}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
  LocalDir: String;
begin
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent()) then
  begin
    DataDir := ExpandConstant('{userappdata}\spotik');
    LocalDir := ExpandConstant('{localappdata}\spotik');
    if DirExists(DataDir) or DirExists(LocalDir) then
    begin
      if MsgBox(ExpandConstant('{cm:RemoveUserDataPrompt}'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        if DirExists(DataDir) then
          DelTree(DataDir, True, True, True);
        if DirExists(LocalDir) then
          DelTree(LocalDir, True, True, True);
      end;
    end;
  end;
end;
