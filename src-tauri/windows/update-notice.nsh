; Only a completed in-app update should produce a notice on the next launch.
!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\.shadowreplay-updated-${VERSION}"
  ${If} $UpdateMode = 1
    Push $0
    ClearErrors
    FileOpen $0 "$INSTDIR\.shadowreplay-updated-${VERSION}" w
    ${IfNot} ${Errors}
      FileClose $0
    ${EndIf}
    Pop $0
  ${EndIf}
  ClearErrors
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Delete "$INSTDIR\.shadowreplay-updated-${VERSION}"
  ClearErrors
!macroend
