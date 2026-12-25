; The Windows installer: the four programs from the release's windows-x64 zip (package-programs.sh), installed for the
; signed-in user alone (no administrator prompt) under %LOCALAPPDATA%\Programs\Unbrowse, with `unbrowse.exe` placed
; beside `unb.exe`, $INSTDIR added to the user's PATH (HKCU\Environment\Path, broadcast with WM_SETTINGCHANGE), a Start
; menu entry for the window, an entry in Settings > Apps that uninstalls it (and removes $INSTDIR from PATH), and the
; window started when the installer finishes. The window starts the node beside itself, so the owner's first screen is
; the window's own setup, as on a Mac.
;
; Built on Linux with makensis (package-windows-installer.sh):
;   makensis -DVERSION=<version> -DNUMERIC=<X.Y.Z.0> -DPROGRAMS=<folder> -DOUTFILE=<setup.exe> unbrowse.nsi
; The owner's data in %USERPROFILE%\.unbrowse is never touched: uninstalling removes the programs alone.

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
ManifestDPIAware true

!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "Unbrowse"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Unbrowse"
InstallDirRegKey HKCU "Software\Unbrowse" "InstallDir"
BrandingText "Unbrowse ${VERSION}"

VIProductVersion "${NUMERIC}"
VIAddVersionKey "ProductName" "Unbrowse"
VIAddVersionKey "CompanyName" "Unbrowse"
VIAddVersionKey "FileDescription" "Unbrowse installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Unbrowse"

!define MUI_ICON "unbrowse.ico"
!define MUI_UNICON "unbrowse.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\unbrowse-window.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open Unbrowse"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Unbrowse"

; Check existing files before changing any of them. Never terminate a running program.
!macro CheckProgram name
  ${If} ${FileExists} "$INSTDIR\${name}"
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\${name}", i 0x40000000, i 0, p 0, i 3, i 0, p 0) p.r0'
    ${If} $0 == -1
      MessageBox MB_OK|MB_ICONSTOP "Cannot update ${name}. Close Unbrowse and try again." /SD IDOK
      SetErrorLevel 32
      Quit
    ${EndIf}
    System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
!macroend

!macro CheckPrograms
  !insertmacro CheckProgram "unbrowse-window.exe"
  !insertmacro CheckProgram "unbrowse-node.exe"
  !insertmacro CheckProgram "agent-browser.exe"
  !insertmacro CheckProgram "unb.exe"
  !insertmacro CheckProgram "unbrowse.exe"
!macroend

Section "Unbrowse" SecMain
  SectionIn RO
  !insertmacro CheckPrograms
  SetOutPath "$INSTDIR"
  ; Remove any prior unbrowse.exe alias before refreshing unb.exe so upgrades never leave a stale copy.
  Delete "$INSTDIR\unbrowse.exe"
  File "${PROGRAMS}\unbrowse-node.exe"
  File "${PROGRAMS}\unb.exe"
  File "${PROGRAMS}\agent-browser.exe"
  File "${PROGRAMS}\unbrowse-window.exe"
  File "${PROGRAMS}\README.md"
  File "unbrowse.ico"
  WriteUninstaller "$INSTDIR\Uninstall Unbrowse.exe"

  ; Place unbrowse.exe beside unb.exe (NTFS hard link, copy fallback) and append $INSTDIR to HKCU\Environment\Path via
  ; unb.exe (Win32 RegQueryValueExW/RegSetValueExW + WM_SETTINGCHANGE: avoids NSIS's 1024-char string limit and preserves
  ; REG_EXPAND_SZ and unexpanded %VAR% entries).
  nsExec::Exec '"$INSTDIR\unb.exe" install --commands'
  Pop $0
  ${Unless} ${FileExists} "$INSTDIR\unbrowse.exe"
    CopyFiles /SILENT "$INSTDIR\unb.exe" "$INSTDIR\unbrowse.exe"
  ${EndUnless}

  CreateShortcut "$SMPROGRAMS\Unbrowse.lnk" "$INSTDIR\unbrowse-window.exe" "" "$INSTDIR\unbrowse.ico"

  WriteRegStr HKCU "Software\Unbrowse" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Unbrowse"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Unbrowse"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://unbrowse.ai"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\unbrowse.ico"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall Unbrowse.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall Unbrowse.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  !insertmacro CheckPrograms
  ; Remove $INSTDIR from HKCU\Environment\Path before deleting unb.exe (and broadcast WM_SETTINGCHANGE).
  ${If} ${FileExists} "$INSTDIR\unb.exe"
    nsExec::Exec '"$INSTDIR\unb.exe" install --remove-commands'
    Pop $0
  ${EndIf}
  Delete "$SMPROGRAMS\Unbrowse.lnk"
  Delete "$INSTDIR\unbrowse-node.exe"
  Delete "$INSTDIR\unb.exe"
  Delete "$INSTDIR\unbrowse.exe"
  Delete "$INSTDIR\agent-browser.exe"
  Delete "$INSTDIR\unbrowse-window.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\unbrowse.ico"
  Delete "$INSTDIR\Uninstall Unbrowse.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegValue HKCU "Software\Unbrowse" "InstallDir"
  DeleteRegKey /ifempty HKCU "Software\Unbrowse"
SectionEnd
