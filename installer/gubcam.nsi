; GubCam Windows Installer & Clean Uninstaller (NSIS 3 Modern UI 2)
; Built strictly with portable .local_env\tools\nsis\makensis.exe

Unicode True
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!define APP_NAME "GubCam"
!ifndef APP_VERSION
  !define APP_VERSION "0.1.3"
!endif
!define APP_PUBLISHER "GubCam Developers"
!define APP_EXE "GubCam.exe"
!define VCAM_DLL "windows_vcam.dll"
!define VCAM_CLSID "{D8B5E7A1-4C3F-4E9A-9B2D-7F1C6A8E5D01}"
!define REG_APP_KEY "Software\GubCam"
!define REG_VCAM_KEY "Software\GubCam\VCam"
!define REG_INSTALLER_KEY "Software\GubCam\Installer"
!define REG_UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\GubCam"
!define REG_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define RING_TOTAL_BYTES "37328896"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "..\dist\installer\GubCam-${APP_VERSION}-Setup.exe"
InstallDir "$PROGRAMFILES64\GubCam"
InstallDirRegKey HKLM "${REG_INSTALLER_KEY}" "InstallDir"
BrandingText "${APP_NAME} ${APP_VERSION}"

; Modern UI configuration
!define MUI_ABORTWARNING
!define MUI_ICON "..\assets\gubcam.ico"
!define MUI_UNICON "..\assets\gubcam.ico"
!define MUI_WELCOMEPAGE_TITLE_3LINES
!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchAsUser
!define MUI_FINISHPAGE_RUN_TEXT "$(DESC_RUN_APP)"

; Pages
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\THIRD_PARTY_LICENSES.txt"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

; Languages (Russian default first, English second)
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"

; Localized strings
LangString SEC_CORE_TITLE ${LANG_RUSSIAN} "GubCam и ADB (обязательно)"
LangString SEC_CORE_TITLE ${LANG_ENGLISH} "GubCam and ADB (required)"
LangString SEC_CORE_DESC ${LANG_RUSSIAN} "Основное приложение GubCam, агент экрана, ADB, фильтры LUT и лицензии."
LangString SEC_CORE_DESC ${LANG_ENGLISH} "Core GubCam host app, scrcpy agent, bundled ADB, sample LUT, and licenses."

LangString SEC_VCAM_TITLE ${LANG_RUSSIAN} "Виртуальная камера Windows"
LangString SEC_VCAM_TITLE ${LANG_ENGLISH} "Windows Virtual Camera"
LangString SEC_VCAM_DESC ${LANG_RUSSIAN} "Регистрация windows_vcam.dll (Media Foundation) и общего буфера vcam_ring.shm для Discord, OBS, Zoom, Teams."
LangString SEC_VCAM_DESC ${LANG_ENGLISH} "Registers windows_vcam.dll (Media Foundation) and vcam_ring.shm IPC for Discord, OBS, Zoom, and Teams."

LangString SEC_SHORTCUTS_TITLE ${LANG_RUSSIAN} "Ярлыки (Пуск и Рабочий стол)"
LangString SEC_SHORTCUTS_TITLE ${LANG_ENGLISH} "Start Menu and Desktop shortcuts"
LangString SEC_SHORTCUTS_DESC ${LANG_RUSSIAN} "Создать ярлыки GubCam в меню «Пуск» и на Рабочем столе."
LangString SEC_SHORTCUTS_DESC ${LANG_ENGLISH} "Creates GubCam shortcuts in the Start Menu and on the Desktop."

LangString SEC_AUTOSTART_TITLE ${LANG_RUSSIAN} "Автозапуск в трее Windows"
LangString SEC_AUTOSTART_TITLE ${LANG_ENGLISH} "Start minimized in system tray"
LangString SEC_AUTOSTART_DESC ${LANG_RUSSIAN} "Запускать GubCam свёрнутым в системный трей при входе в Windows."
LangString SEC_AUTOSTART_DESC ${LANG_ENGLISH} "Launches GubCam minimized to tray on Windows sign-in."

LangString DESC_RUN_APP ${LANG_RUSSIAN} "Запустить GubCam"
LangString DESC_RUN_APP ${LANG_ENGLISH} "Launch GubCam"

LangString MSG_STOP_FAILED ${LANG_RUSSIAN} "Не удалось закрыть запущенный GubCam. Пожалуйста, закройте его вручную и повторите."
LangString MSG_STOP_FAILED ${LANG_ENGLISH} "Could not close a running GubCam instance. Please close it manually and retry."

LangString MSG_REMOVE_DATA ${LANG_RUSSIAN} "Удалить также сохранённые настройки и записи GubCam в %LOCALAPPDATA%\GubCam?"
LangString MSG_REMOVE_DATA ${LANG_ENGLISH} "Also remove saved GubCam settings and captures in %LOCALAPPDATA%\GubCam?"

; Ensure 64-bit registry view on x64 Windows
Function .onInit
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
FunctionEnd

; Launch GubCam de-elevated via explorer.exe so Drag-and-Drop (WM_DROPFILES) works under UIPI.
Function LaunchAsUser
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\${APP_EXE}"'
FunctionEnd

Function un.onInit
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; Section 1: Core Application + Bundled ADB + Agent + LUTs + Scripts
; ---------------------------------------------------------------------------
Section "$(SEC_CORE_TITLE)" SecCore
  SectionIn RO

  ; Stop running instance right before replacing files (after user consent)
  nsExec::ExecToLog 'taskkill.exe /IM "${APP_EXE}" /T'
  Pop $R0
  Sleep 400
  nsExec::ExecToLog 'taskkill.exe /F /IM "${APP_EXE}" /T'
  Pop $R0
  Sleep 200

  SetOutPath "$INSTDIR"
  File "..\dist\windows\${APP_EXE}"
  ; Clean up any previous deferred-delete backups
  Delete "$INSTDIR\${VCAM_DLL}.old*"

  ; Release existing windows_vcam.dll if locked by FrameServer or an open app (Discord/Telegram/OBS)
  IfFileExists "$INSTDIR\${VCAM_DLL}" 0 vcam_copy_ready
    Delete "$INSTDIR\${VCAM_DLL}"
    IfFileExists "$INSTDIR\${VCAM_DLL}" 0 vcam_copy_ready
      DetailPrint "Stopping Windows Camera Frame Server to release ${VCAM_DLL}..."
      nsExec::ExecToLog 'sc.exe stop FrameServer'
      Pop $R0
      Sleep 1500
      Delete "$INSTDIR\${VCAM_DLL}"
      IfFileExists "$INSTDIR\${VCAM_DLL}" 0 vcam_copy_ready
        ; Windows allows renaming an in-use DLL in the same directory even when held by Discord/OBS
        DetailPrint "${VCAM_DLL} is still in use; moving aside for replacement..."
        StrCpy $R1 1
        vcam_rename_loop:
          IfFileExists "$INSTDIR\${VCAM_DLL}.old$R1" 0 vcam_rename_try
            IntOp $R1 $R1 + 1
            Goto vcam_rename_loop
        vcam_rename_try:
          Rename "$INSTDIR\${VCAM_DLL}" "$INSTDIR\${VCAM_DLL}.old$R1"
          Delete /REBOOTOK "$INSTDIR\${VCAM_DLL}.old$R1"
  vcam_copy_ready:
  File "..\dist\windows\${VCAM_DLL}"
  File "..\dist\windows\gubcam-agent.jar"
  ; Stop lingering ADB daemon holding adb.exe / AdbWin*.dll open during reinstall/upgrade
  IfFileExists "$INSTDIR\adb.exe" 0 adb_copy_ready
    nsExec::ExecToLog '"$INSTDIR\adb.exe" kill-server'
    Pop $R0
    Sleep 300
    Delete "$INSTDIR\adb.exe"
    IfFileExists "$INSTDIR\adb.exe" 0 adb_copy_ready
      System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_ADB_PATH", w "$INSTDIR\adb.exe")'
      nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $$_.Path -eq $$env:GUBCAM_ADB_PATH } | Stop-Process -Force -ErrorAction SilentlyContinue"'
      Pop $R0
      System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_ADB_PATH", p 0)'
      Sleep 400
      Delete "$INSTDIR\adb.exe"
  adb_copy_ready:
  File "..\dist\windows\adb.exe"
  File "..\dist\windows\AdbWinApi.dll"
  File "..\dist\windows\AdbWinUsbApi.dll"
  File "..\dist\windows\THIRD_PARTY_LICENSES.txt"

  SetOutPath "$INSTDIR\luts"
  File /nonfatal "..\dist\windows\luts\*.*"

  SetOutPath "$INSTDIR\scripts"
  File /nonfatal "..\dist\windows\scripts\*.*"

  ; Save install location and write uninstaller
  WriteRegStr HKLM "${REG_INSTALLER_KEY}" "InstallDir" "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Register in Windows "Installed apps"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "${REG_UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKLM "${REG_UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${REG_UNINSTALL_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKLM "${REG_UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

; ---------------------------------------------------------------------------
; Section 2: Windows 11 Media Foundation Virtual Camera (COM DLL + SHM IPC)
; ---------------------------------------------------------------------------
Section "$(SEC_VCAM_TITLE)" SecVCam
  SetOutPath "$INSTDIR"
  ; Prepare %ProgramData%\GubCam\ipc\vcam_ring.shm with fixed 37,328,896-byte size
  CreateDirectory "$APPDATA" ; no-op safety
  SetShellVarContext all
  StrCpy $3 "$APPDATA\GubCam"
  StrCpy $0 "$3\ipc"
  CreateDirectory "$0"
  StrCpy $1 "$0\vcam_ring.shm"
  SetShellVarContext current

  System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_RING_PATH", w "$1")'
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "& { $$p = $$env:GUBCAM_RING_PATH; [long]$$len = ${RING_TOTAL_BYTES}; $$fs = $$null; try { $$fs=[IO.File]::Open($$p,[IO.FileMode]::OpenOrCreate,[IO.FileAccess]::ReadWrite,[IO.FileShare]::ReadWrite); if ($$fs.Length -ne $$len) { $$fs.SetLength($$len) } } finally { if ($$null -ne $$fs) { $$fs.Dispose() } } }"'
  Pop $R0
  System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_RING_PATH", p 0)'

  ; Grant ACLs for Session 0 LOCAL SERVICE (*S-1-5-19), ALL APPLICATION PACKAGES (*S-1-15-2-1),
  ; INTERACTIVE (*S-1-5-4), and Users (*S-1-5-32-545) so FrameServer and apps can load/map VCam IPC
  nsExec::ExecToLog 'icacls.exe "$INSTDIR\${VCAM_DLL}" /grant "*S-1-5-19:(RX)" "*S-1-15-2-1:(RX)" "*S-1-5-32-545:(RX)"'
  Pop $R0
  nsExec::ExecToLog 'icacls.exe "$3" /grant "*S-1-5-19:(RX)" "*S-1-15-2-1:(RX)"'
  Pop $R0
  nsExec::ExecToLog 'icacls.exe "$0" /grant "*S-1-5-19:(OI)(CI)M" "*S-1-5-4:(OI)(CI)M" "*S-1-5-32-545:(OI)(CI)M" "*S-1-15-2-1:(OI)(CI)R"'
  Pop $R0
  nsExec::ExecToLog 'icacls.exe "$1" /grant "*S-1-5-19:(M)" "*S-1-5-4:(M)" "*S-1-5-32-545:(M)" "*S-1-15-2-1:(R)"'
  Pop $R0

  WriteRegStr HKLM "${REG_VCAM_KEY}" "RingPath" "$1"
  WriteRegStr HKLM "${REG_VCAM_KEY}" "DllPath" "$INSTDIR\${VCAM_DLL}"
  nsExec::ExecToLog 'regsvr32.exe /s "$INSTDIR\${VCAM_DLL}"'
  Pop $2
  ${If} $2 == 0
    WriteRegDWORD HKLM "${REG_INSTALLER_KEY}" "VCamInstalled" 1
  ${Else}
    DetailPrint "regsvr32 returned code $2"
  ${EndIf}
SectionEnd

; ---------------------------------------------------------------------------
; Section 3: Start Menu & Desktop Shortcuts
; ---------------------------------------------------------------------------
Section "$(SEC_SHORTCUTS_TITLE)" SecShortcuts
  SetOutPath "$INSTDIR"
  SetShellVarContext all
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  SetShellVarContext current
SectionEnd

; ---------------------------------------------------------------------------
; Section 4: Autostart in System Tray (enabled by default)
; ---------------------------------------------------------------------------
Section "$(SEC_AUTOSTART_TITLE)" SecAutostart
  WriteRegStr HKCU "${REG_RUN_KEY}" "${APP_NAME}" '"$INSTDIR\${APP_EXE}" --tray'
SectionEnd

; Component descriptions
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "$(SEC_CORE_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecVCam} "$(SEC_VCAM_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecShortcuts} "$(SEC_SHORTCUTS_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} "$(SEC_AUTOSTART_DESC)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ---------------------------------------------------------------------------
; Clean Uninstaller
; ---------------------------------------------------------------------------
Section "Uninstall"
  ; 1. Stop running GubCam (including tray)
  nsExec::ExecToLog 'taskkill.exe /IM "${APP_EXE}" /T'
  Pop $R0
  Sleep 400
  nsExec::ExecToLog 'taskkill.exe /F /IM "${APP_EXE}" /T'
  Pop $R0
  Sleep 200

  ; 2. Stop FrameServer first so windows_vcam.dll and vcam_ring.shm can be removed cleanly
  ${If} ${FileExists} "$INSTDIR\${VCAM_DLL}"
    nsExec::ExecToLog 'regsvr32.exe /u /s "$INSTDIR\${VCAM_DLL}"'
    Pop $R0
  ${EndIf}
  nsExec::ExecToLog 'sc.exe stop FrameServer'
  Pop $R0
  Sleep 1000

  ; Always remove VCam registry keys and IPC ring (even if a prior install failed mid-way)
  DeleteRegKey HKLM "SOFTWARE\Classes\CLSID\${VCAM_CLSID}"
  DeleteRegKey HKLM "${REG_VCAM_KEY}"
  SetShellVarContext all
  Delete "$APPDATA\GubCam\ipc\vcam_ring.shm"
  ${If} ${FileExists} "$APPDATA\GubCam\ipc\vcam_ring.shm"
    Delete /REBOOTOK "$APPDATA\GubCam\ipc\vcam_ring.shm"
    RMDir /REBOOTOK "$APPDATA\GubCam\ipc"
    RMDir /REBOOTOK "$APPDATA\GubCam"
  ${EndIf}
  RMDir /r "$APPDATA\GubCam\ipc"
  RMDir "$APPDATA\GubCam"
  SetShellVarContext current

  ; 3. Remove autostart & shortcuts
  DeleteRegValue HKCU "${REG_RUN_KEY}" "${APP_NAME}"
  SetShellVarContext all
  Delete "$DESKTOP\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  SetShellVarContext current

  ; 4. Remove installed files & folder
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${VCAM_DLL}"
  IfFileExists "$INSTDIR\${VCAM_DLL}" 0 un_vcam_removed
    Delete /REBOOTOK "$INSTDIR\${VCAM_DLL}"
    RMDir /REBOOTOK "$INSTDIR"
  un_vcam_removed:
  ; Remove all deferred-delete .old* backups (including .old1 and .old4+)
  FindFirst $R2 $R3 "$INSTDIR\${VCAM_DLL}.old*"
  un_old_loop:
    StrCmp $R3 "" un_old_done
    Delete "$INSTDIR\$R3"
    Delete /REBOOTOK "$INSTDIR\$R3"
    FindNext $R2 $R3
    Goto un_old_loop
  un_old_done:
  FindClose $R2
  Delete "$INSTDIR\gubcam-agent.jar"
  IfFileExists "$INSTDIR\adb.exe" 0 un_adb_removed
    nsExec::ExecToLog '"$INSTDIR\adb.exe" kill-server'
    Pop $R0
    Sleep 300
    Delete "$INSTDIR\adb.exe"
    IfFileExists "$INSTDIR\adb.exe" 0 un_adb_removed
      System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_ADB_PATH", w "$INSTDIR\adb.exe")'
      nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "Get-Process adb -ErrorAction SilentlyContinue | Where-Object { $$_.Path -eq $$env:GUBCAM_ADB_PATH } | Stop-Process -Force -ErrorAction SilentlyContinue"'
      Pop $R0
      System::Call 'kernel32::SetEnvironmentVariableW(w "GUBCAM_ADB_PATH", p 0)'
      Sleep 400
      Delete "$INSTDIR\adb.exe"
      IfFileExists "$INSTDIR\adb.exe" 0 un_adb_removed
        Delete /REBOOTOK "$INSTDIR\adb.exe"
        Delete /REBOOTOK "$INSTDIR\AdbWinApi.dll"
        Delete /REBOOTOK "$INSTDIR\AdbWinUsbApi.dll"
        RMDir /REBOOTOK "$INSTDIR"
  un_adb_removed:
  Delete "$INSTDIR\AdbWinApi.dll"
  Delete "$INSTDIR\AdbWinUsbApi.dll"
  Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\luts"
  RMDir /r "$INSTDIR\scripts"
  RMDir "$INSTDIR"

  ; 6. Remove installer & Uninstall registry keys
  DeleteRegKey HKLM "${REG_UNINSTALL_KEY}"
  DeleteRegKey HKLM "${REG_INSTALLER_KEY}"
  DeleteRegKey /ifempty HKLM "${REG_APP_KEY}"

  ; 7. Optionally remove saved user settings/captures (interactive mode only)
  IfSilent skip_user_data
    MessageBox MB_YESNO|MB_ICONQUESTION "$(MSG_REMOVE_DATA)" IDNO skip_user_data
    RMDir /r "$LOCALAPPDATA\GubCam"
  skip_user_data:
SectionEnd
