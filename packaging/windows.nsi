Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma
Name "Agent Mesh"
OutFile "..\target\installers\Agent-Mesh-${VERSION}-Windows-x64.exe"
InstallDir "$LOCALAPPDATA\Programs\Agent Mesh"
Icon "..\crates\ui-iced\assets\agent-mesh.ico"
UninstallIcon "..\crates\ui-iced\assets\agent-mesh.ico"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Agent Mesh"
VIAddVersionKey "FileDescription" "Agent Mesh Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Agent Mesh contributors"
!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\AgentMesh"
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section
  SetOutPath "$INSTDIR"
  File "..\target\release\agent-mesh.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Agent Mesh.lnk" "$INSTDIR\agent-mesh.exe"
  WriteRegStr HKCU "${UninstallKey}" "DisplayName" "Agent Mesh"
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayIcon" "$INSTDIR\agent-mesh.exe"
  WriteRegStr HKCU "${UninstallKey}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UninstallKey}" "NoModify" 1
  WriteRegDWORD HKCU "${UninstallKey}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Agent Mesh.lnk"
  Delete "$INSTDIR\agent-mesh.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UninstallKey}"
SectionEnd
