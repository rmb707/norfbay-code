; What Tauri's installer doesn't know: the daemon goes on after the app is closed, so it holds its file.

!macro CLOSE_NB_CODE
  ; The app first, because it starts its daemon again. This asks the person.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ; Only the daemon in this folder: others can belong to another copy.
  System::Call 'kernel32::SetEnvironmentVariable(t "NB_FOLDER", t "$INSTDIR")'
  nsExec::Exec `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | ? { $$_.ExecutablePath -eq ($$env:NB_FOLDER + '\nbd.exe') } | % { Stop-Process -Force -Id $$_.ProcessId; Wait-Process -Timeout 20 -Id $$_.ProcessId }"`
  Pop $0
  ; Should that not have worked, Windows does it, which takes half a minute.
  Push $PassiveMode
  StrCpy $PassiveMode 1
  !insertmacro CheckIfAppIsRunning "$INSTDIR\nbd.exe" "${PRODUCTNAME}"
  Pop $PassiveMode
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CLOSE_NB_CODE
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CLOSE_NB_CODE
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; The name under which its notices come. The daemon enters it again when it needs it.
  DeleteRegKey HKCU "Software\Classes\AppUserModelId\com.norfbay.nbcode"
  ${If} $UpdateMode <> 1
  ${AndIf} $PassiveMode <> 1
    MessageBox MB_OK|MB_ICONINFORMATION "Your conversations and settings are still in $PROFILE\.nb-code. Delete that folder if you no longer need them. Saved keys are in Windows Credential Manager." /SD IDOK
  ${EndIf}
!macroend
