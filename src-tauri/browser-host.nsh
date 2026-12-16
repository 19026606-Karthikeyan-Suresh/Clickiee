!define CLICKIEE_CHROME_HOST "Software\Google\Chrome\NativeMessagingHosts\com.clickiee.selection"
!define CLICKIEE_EDGE_HOST "Software\Microsoft\Edge\NativeMessagingHosts\com.clickiee.selection"

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr HKCU "${CLICKIEE_CHROME_HOST}" "" "$INSTDIR\browser-host.json"
  WriteRegStr HKCU "${CLICKIEE_EDGE_HOST}" "" "$INSTDIR\browser-host.json"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  DeleteRegKey HKCU "${CLICKIEE_CHROME_HOST}"
  DeleteRegKey HKCU "${CLICKIEE_EDGE_HOST}"
!macroend
