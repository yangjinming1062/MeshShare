!macro NSIS_HOOK_POSTINSTALL
  ExecWait '"$INSTDIR\meshshare.exe" --meshshare-register-agent-skill'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\meshshare.exe" --meshshare-unregister-agent-skill'
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "MeshShare"
!macroend
