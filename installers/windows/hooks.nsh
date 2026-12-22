; FR — Installe le service LanPulse et nettoie tout à la désinstallation, sauf pendant une mise à jour.
; EN — Installs the LanPulse service and cleans everything on uninstall, except during an update.
!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec '"$INSTDIR\lanpulse-agent.exe" install'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec '"$INSTDIR\lanpulse-agent.exe" uninstall'
  Pop $0
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LanPulse"
    SetShellVarContext current
    RMDir /r "$APPDATA\cm.lanpulse.app"
    RMDir /r "$LOCALAPPDATA\cm.lanpulse.app"
    SetShellVarContext all
  ${EndIf}
!macroend
