Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"

!ifndef APP_VERSION
  !error "APP_VERSION must be defined via /DAPP_VERSION=..."
!endif
!ifndef STAGING_DIR
  !error "STAGING_DIR must be defined via /DSTAGING_DIR=..."
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined via /DOUT_FILE=..."
!endif
!ifndef REPO_ROOT
  !error "REPO_ROOT must be defined via /DREPO_ROOT=..."
!endif

Name "Word Hunter ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Word Hunter"
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\WordHunter" "InstallLocation"
BrandingText "Word Hunter"

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\WordHunter"
!define MUI_ICON "${REPO_ROOT}\native\assets\icons\icon.ico"
!define MUI_UNICON "${REPO_ROOT}\native\assets\icons\icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\wordhunter-native.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Word Hunter"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${REPO_ROOT}\LICENSE"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "Word Hunter" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  File /r "${STAGING_DIR}\*.*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  Delete "$SMPROGRAMS\Word Hunter Native\Word Hunter (Native Beta).lnk"
  Delete "$SMPROGRAMS\Word Hunter Native\Word Hunter (Native).lnk"
  Delete "$SMPROGRAMS\Word Hunter Native\Uninstall.lnk"
  RMDir "$SMPROGRAMS\Word Hunter Native"
  Delete "$DESKTOP\Word Hunter (Native Beta).lnk"
  Delete "$DESKTOP\Word Hunter (Native).lnk"
  CreateDirectory "$SMPROGRAMS\Word Hunter"
  CreateShortcut "$SMPROGRAMS\Word Hunter\Word Hunter.lnk" "$INSTDIR\wordhunter-native.exe" "" "$INSTDIR\wordhunter-native.exe" 0
  CreateShortcut "$SMPROGRAMS\Word Hunter\Uninstall.lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0
SectionEnd

Section "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\Word Hunter.lnk" "$INSTDIR\wordhunter-native.exe" "" "$INSTDIR\wordhunter-native.exe" 0
SectionEnd

Section -Post
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "Word Hunter"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Ironship"
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "https://github.com/Ironship/WordHunter"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\wordhunter-native.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  SectionGetSize ${SecMain} $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" $0
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\Word Hunter.lnk"
  Delete "$DESKTOP\Word Hunter (Native).lnk"
  Delete "$DESKTOP\Word Hunter (Native Beta).lnk"
  Delete "$SMPROGRAMS\Word Hunter\Word Hunter.lnk"
  Delete "$SMPROGRAMS\Word Hunter\Uninstall.lnk"
  RMDir "$SMPROGRAMS\Word Hunter"
  Delete "$SMPROGRAMS\Word Hunter Native\Word Hunter (Native).lnk"
  Delete "$SMPROGRAMS\Word Hunter Native\Word Hunter (Native Beta).lnk"
  Delete "$SMPROGRAMS\Word Hunter Native\Uninstall.lnk"
  RMDir "$SMPROGRAMS\Word Hunter Native"

  Delete "$INSTDIR\wordhunter-native.exe"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\THIRD-PARTY-NOTICES.md"
  Delete "$INSTDIR\THIRD-PARTY-LICENSES.html"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\ocr-runtime"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd
