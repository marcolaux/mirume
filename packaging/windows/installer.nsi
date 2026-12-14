; Mirume Windows Installer (NSIS 3)
; Built in CI via:
;   makensis -DVERSION=0.2.0 -DBUILD_NUMBER=10 -DSTAGE_DIR=... -DOUTFILE=... packaging/windows/installer.nsi
;
; Supports interactive per-user installation as well as silent in-place auto-updates:
;   Mirume-<version>-windows-x64-setup.exe /S /LAUNCH
; When invoked with /LAUNCH (used by the built-in Windows auto-updater), waits briefly
; for any running mirume.exe to exit, replaces all files in $INSTDIR, and relaunches Mirume.

Unicode True
!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !define VERSION "0.2.0"
!endif
!ifndef BUILD_NUMBER
  !define BUILD_NUMBER "10"
!endif
!ifndef STAGE_DIR
  !define STAGE_DIR "..\..\build\windows-stage"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\..\build\Mirume-${VERSION}-windows-x64-setup.exe"
!endif

!define APP_NAME "Mirume"
!define APP_PUBLISHER "Marco Laux"
!define APP_URL "https://mirume.miniml.net/"
!define APP_EXE "mirume.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Mirume"

Name "${APP_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Mirume"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "Mirume ${VERSION}"

VIProductVersion "${VERSION}.${BUILD_NUMBER}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "FileDescription" "Mirume Installer"
VIAddVersionKey "FileVersion" "${VERSION}.${BUILD_NUMBER}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright (c) Marco Laux"

!define MUI_ICON "..\icons\mirume.ico"
!define MUI_UNICON "..\icons\mirume.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "German"

Var LaunchAfterSilent

Function .onInit
  StrCpy $LaunchAfterSilent "0"
  ${GetParameters} $R0
  ${GetOptions} $R0 "/LAUNCH" $R1
  IfErrors +2 0
    StrCpy $LaunchAfterSilent "1"
FunctionEnd

Section "Mirume" SecMain
  SectionIn RO

  ; During silent auto-update, wait briefly for the exiting mirume.exe to release file locks.
  IfSilent 0 +5
    StrCpy $0 0
    wait_loop:
      ClearErrors
      FileOpen $1 "$INSTDIR\${APP_EXE}" a
      IfErrors 0 wait_done
      IntOp $0 $0 + 1
      IntCmp $0 40 wait_done wait_sleep wait_done
    wait_sleep:
      Sleep 250
      Goto wait_loop
    wait_done:
      IfErrors +2 0
        FileClose $1

  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*.*"

  ; Start Menu & Desktop shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\uninstall.exe"
  IfSilent +2 0
    CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  ; File associations (.mirume, .mirumestyle) for current user
  WriteRegStr HKCU "Software\Classes\.mirume" "" "Mirume.Project"
  WriteRegStr HKCU "Software\Classes\Mirume.Project" "" "Mirume Project"
  WriteRegStr HKCU "Software\Classes\Mirume.Project\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\Mirume.Project\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  WriteRegStr HKCU "Software\Classes\.mirumestyle" "" "Mirume.Style"
  WriteRegStr HKCU "Software\Classes\Mirume.Style" "" "Mirume Style"
  WriteRegStr HKCU "Software\Classes\Mirume.Style\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\Mirume.Style\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'

  ; Write uninstaller and Add/Remove Programs metadata
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"

  ; Notify Explorer of file associations
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'

  ; Relaunch after silent auto-update when requested via /LAUNCH
  StrCmp $LaunchAfterSilent "1" 0 +2
    Exec '"$INSTDIR\${APP_EXE}"'
SectionEnd

Section "Uninstall"
  RMDir /r "$INSTDIR\resources"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\mirume-raw-worker.exe"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall ${APP_NAME}.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "Software\Classes\.mirume"
  DeleteRegKey HKCU "Software\Classes\Mirume.Project"
  DeleteRegKey HKCU "Software\Classes\.mirumestyle"
  DeleteRegKey HKCU "Software\Classes\Mirume.Style"

  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd
