Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma
ManifestDPIAware true
!include "MUI2.nsh"
!include "Sections.nsh"

!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\AgentMesh"
!define DefaultDir "$LOCALAPPDATA\Programs\Agent Mesh"
!define MUI_ICON "..\crates\ui-iced\assets\agent-mesh.ico"
!define MUI_UNICON "${MUI_ICON}"
Name "Agent Mesh"
BrandingText "Agent Mesh ${VERSION}"
OutFile "..\target\installers\Agent-Mesh-${VERSION}-Windows-x64.exe"
InstallDir "${DefaultDir}"
InstallDirRegKey HKCU "${UninstallKey}" "InstallLocation"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Agent Mesh"
VIAddVersionKey "FileDescription" "Agent Mesh Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Agent Mesh contributors"
Var StartFolder
Var PreviousFolder
Var PreviousInstall

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckDestination
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_COMPONENTSPAGE_SMALLDESC
!insertmacro MUI_PAGE_COMPONENTS
; The standard Start Menu page has its own opt-out checkbox.
!insertmacro MUI_PAGE_STARTMENU Application $StartFolder
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\agent-mesh.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Ukrainian"

LangString DesktopLabel ${LANG_ENGLISH} "Create a desktop shortcut"
LangString DesktopLabel ${LANG_UKRAINIAN} "Створити ярлик на робочому столі"
LangString DesktopHelp ${LANG_ENGLISH} "Add Agent Mesh to your desktop. You can choose a Start Menu folder on the next page."
LangString DesktopHelp ${LANG_UKRAINIAN} "Додати Agent Mesh на робочий стіл. На наступному кроці можна вибрати папку в меню «Пуск»."
LangString AppHelp ${LANG_ENGLISH} "Install Agent Mesh for your Windows account. Close Agent Mesh before updating."
LangString AppHelp ${LANG_UKRAINIAN} "Встановити Agent Mesh для вашого облікового запису Windows. Перед оновленням закрийте Agent Mesh."
LangString Occupied ${LANG_ENGLISH} "This folder contains another installation. Choose an empty folder."
LangString Occupied ${LANG_UKRAINIAN} "У цій папці вже є інша інсталяція. Виберіть порожню папку."
LangString MoveHelp ${LANG_ENGLISH} "To update, use $PreviousInstall. To change folders, uninstall Agent Mesh first. Your chats and settings will be kept."
LangString MoveHelp ${LANG_UKRAINIAN} "Для оновлення виберіть $PreviousInstall. Щоб змінити папку, спочатку видаліть Agent Mesh. Чати й налаштування збережуться."
LangString WriteError ${LANG_ENGLISH} "Could not write the selected files. Close Agent Mesh and check folder permissions."
LangString WriteError ${LANG_UKRAINIAN} "Не вдалося записати вибрані файли. Закрийте Agent Mesh і перевірте права доступу до папки."

Function CheckDestination
  ${If} $INSTDIR != $PreviousInstall
    ${If} $PreviousInstall != ""
    ${AndIf} ${FileExists} "$PreviousInstall\agent-mesh.exe"
      MessageBox MB_ICONEXCLAMATION|MB_OK "$(MoveHelp)" /SD IDOK
      Abort
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\Uninstall.exe"
    ${OrIf} ${FileExists} "$INSTDIR\agent-mesh.exe"
      MessageBox MB_ICONEXCLAMATION|MB_OK "$(Occupied)" /SD IDOK
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

; A '>' prefix is the StartMenu plug-in's persisted "no shortcut" selection.
!macro RemoveStartLink
  StrCpy $0 $PreviousFolder 1
  ${If} $PreviousFolder != ""
  ${AndIf} $0 != ">"
    Delete "$SMPROGRAMS\$PreviousFolder\Agent Mesh.lnk"
    RMDir "$SMPROGRAMS\$PreviousFolder"
  ${EndIf}
!macroend

!macro CheckWrite
  ${If} ${Errors}
    MessageBox MB_ICONSTOP|MB_OK "$(WriteError)" /SD IDOK
    Abort
  ${EndIf}
!macroend

Section "!Agent Mesh" SecApp
  SectionIn RO
  Call CheckDestination
  ClearErrors
  SetOutPath "$INSTDIR"
  !insertmacro CheckWrite
  SetOverwrite try
  File "..\target\release\agent-mesh.exe"
  !insertmacro CheckWrite
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  !insertmacro CheckWrite

  WriteRegStr HKCU "${UninstallKey}" "DisplayName" "Agent Mesh"
  WriteRegStr HKCU "${UninstallKey}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayIcon" "$INSTDIR\agent-mesh.exe"
  WriteRegStr HKCU "${UninstallKey}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UninstallKey}" "NoModify" 1
  WriteRegDWORD HKCU "${UninstallKey}" "NoRepair" 1
  !insertmacro CheckWrite

  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    CreateDirectory "$SMPROGRAMS\$StartFolder"
    CreateShortcut "$SMPROGRAMS\$StartFolder\Agent Mesh.lnk" "$INSTDIR\agent-mesh.exe"
    !insertmacro CheckWrite
  !insertmacro MUI_STARTMENU_WRITE_END
  ${If} $PreviousFolder != $StartFolder
    !insertmacro RemoveStartLink
  ${EndIf}
  WriteRegStr HKCU "${UninstallKey}" "StartMenuFolder" "$StartFolder"
  ${If} $PreviousInstall != ""
  ${AndIf} $PreviousFolder == ""
    ; 0.1.0 put this shortcut directly in Programs.
    Delete "$SMPROGRAMS\Agent Mesh.lnk"
  ${EndIf}
SectionEnd

Section "$(DesktopLabel)" SecDesktop
  ClearErrors
  CreateShortcut "$DESKTOP\Agent Mesh.lnk" "$INSTDIR\agent-mesh.exe"
  !insertmacro CheckWrite
  WriteRegDWORD HKCU "${UninstallKey}" "DesktopShortcut" 1
SectionEnd

Section -SaveChoices
  ${IfNot} ${SectionIsSelected} ${SecDesktop}
    ReadRegDWORD $0 HKCU "${UninstallKey}" "DesktopShortcut"
    ${If} $0 == 1
      Delete "$DESKTOP\Agent Mesh.lnk"
    ${EndIf}
    WriteRegDWORD HKCU "${UninstallKey}" "DesktopShortcut" 0
  ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecApp} "$(AppHelp)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(DesktopHelp)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Function .onInit
  ReadRegStr $PreviousInstall HKCU "${UninstallKey}" "InstallLocation"
  ${If} $PreviousInstall == ""
    ReadRegStr $0 HKCU "${UninstallKey}" "DisplayIcon"
    ${If} $0 == "${DefaultDir}\agent-mesh.exe"
      StrCpy $PreviousInstall "${DefaultDir}"
    ${EndIf}
  ${EndIf}
  ReadRegStr $PreviousFolder HKCU "${UninstallKey}" "StartMenuFolder"
  StrCpy $StartFolder $PreviousFolder
  ReadRegDWORD $0 HKCU "${UninstallKey}" "DesktopShortcut"
  ${If} $0 == "0"
    !insertmacro UnselectSection ${SecDesktop}
  ${EndIf}
FunctionEnd

Section "Uninstall"
  Delete "$INSTDIR\agent-mesh.exe"
  ${If} ${FileExists} "$INSTDIR\agent-mesh.exe"
    MessageBox MB_ICONSTOP|MB_OK "$(WriteError)" /SD IDOK
    Abort
  ${EndIf}
  ReadRegDWORD $0 HKCU "${UninstallKey}" "DesktopShortcut"
  ${If} $0 == 1
    Delete "$DESKTOP\Agent Mesh.lnk"
  ${EndIf}
  ReadRegStr $PreviousFolder HKCU "${UninstallKey}" "StartMenuFolder"
  !insertmacro RemoveStartLink
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UninstallKey}"
SectionEnd
