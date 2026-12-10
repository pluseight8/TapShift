Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "x64.nsh"

!define APP_KEY "Software\TapShift"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\TapShift"

Name "TapShift"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\TapShift"

!define MUI_ABORTWARNING
!define MUI_ICON "TapShift.ico"
!define MUI_UNICON "TapShift.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\tapshift.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  SetShellVarContext current
  SetRegView 64
  ReadRegStr $0 HKCU "${APP_KEY}" "InstallDir"
  ${If} $0 != ""
    StrCpy $INSTDIR $0
  ${EndIf}
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "TapShift requires an x64 Windows installation." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  !insertmacro MUI_LANGDLL_DISPLAY
FunctionEnd

Section
  ; Stage the complete executable before replacing an older installation.
  ClearErrors
  SetOutPath "$INSTDIR"
  File /oname=tapshift.installing.exe "${BINARY}"
  IfErrors failed
  File /oname=LICENSE.txt "..\..\LICENSE"
  IfErrors failed
  File /oname=SourceSans3-LICENSE.txt "..\..\assets\fonts\LICENSE.md"
  IfErrors failed
  File "..\THIRD-PARTY.txt"
  IfErrors failed
  File "TapShift.ico"
  IfErrors failed
  Delete "$INSTDIR\tapshift.previous.exe"
  IfFileExists "$INSTDIR\tapshift.exe" 0 upgraded
    Rename "$INSTDIR\tapshift.exe" "$INSTDIR\tapshift.previous.exe"
    IfErrors failed
  upgraded:
  Rename "$INSTDIR\tapshift.installing.exe" "$INSTDIR\tapshift.exe"
  IfErrors restore
  Delete "$INSTDIR\tapshift.previous.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors failed
  CreateShortcut "$SMPROGRAMS\TapShift.lnk" "$INSTDIR\tapshift.exe" "" "$INSTDIR\TapShift.ico"
  WriteRegStr HKCU "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "TapShift"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\TapShift.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "TapShift contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/pluseight8/TapShift"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  Goto done

  restore:
    Rename "$INSTDIR\tapshift.previous.exe" "$INSTDIR\tapshift.exe"
  failed:
    Delete "$INSTDIR\tapshift.installing.exe"
    MessageBox MB_OK|MB_ICONSTOP "$(INSTALL_FAILED)" /SD IDOK
    SetErrorLevel 1
    Abort
  done:
SectionEnd

LangString INSTALL_FAILED ${LANG_RUSSIAN} "Не удалось установить TapShift. Закройте приложение и повторите установку."
LangString INSTALL_FAILED ${LANG_ENGLISH} "Could not install TapShift. Close the app and run Setup again."

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  ClearErrors
  Delete "$INSTDIR\tapshift.exe"
  IfErrors 0 removed
    MessageBox MB_OK|MB_ICONSTOP "$(REMOVE_FAILED)" /SD IDOK
    SetErrorLevel 1
    Abort
  removed:
  Delete "$INSTDIR\tapshift.installing.exe"
  Delete "$INSTDIR\tapshift.previous.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\SourceSans3-LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\TapShift.ico"
  Delete "$SMPROGRAMS\TapShift.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd

LangString REMOVE_FAILED ${LANG_RUSSIAN} "Закройте TapShift и повторите удаление."
LangString REMOVE_FAILED ${LANG_ENGLISH} "Close TapShift and run the uninstaller again."
