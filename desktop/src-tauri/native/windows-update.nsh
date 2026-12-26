; Windows on ARM can keep the old executable open briefly after Desktop exits.
; Use a fresh Restart Manager session so released locks disappear between checks.
!macro NSIS_HOOK_PREINSTALL
  ${If} $UpdateMode = 1
  ${AndIf} $PassiveMode = 1
    ${For} $4 1 12
      !insertmacro RestartManager_StartSession $R0
      ${If} $R0 == ""
        ${ExitFor}
      ${EndIf}
      !insertmacro RestartManager_RegisterFile $R0 "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} $0 = 0
        System::Call 'RSTRTMGR::RmGetList(i R0, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ${EndIf}
      !insertmacro RestartManager_EndSession $R0
      ${If} $0 != ${ERROR_MORE_DATA}
        ${ExitFor}
      ${EndIf}
      Sleep 250
    ${Next}
  ${EndIf}
!macroend

; Handle /R here so a transient sharing violation doesn't leave Desktop closed.
!macro NSIS_HOOK_POSTINSTALL
  ${If} $UpdateMode = 1
  ${AndIf} $PassiveMode = 1
    ${GetOptions} $CMDLINE "/R" $R0
    ${IfNot} ${Errors}
      ${GetOptions} $CMDLINE "/ARGS" $R0
      ; Consume /R so Tauri's .onInstSuccess won't launch a second copy.
      StrCpy $CMDLINE ""
      ${For} $1 0 4
        ${If} $1 > 0
          Sleep 500
        ${EndIf}
        nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" "$R0"
        Pop $0
        ${If} $0 == "0"
          ${ExitFor}
        ${EndIf}
      ${Next}
      ${If} $0 != "0"
        MessageBox MB_ICONINFORMATION|MB_OK "Update installed. Please reopen QubicSwap."
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
