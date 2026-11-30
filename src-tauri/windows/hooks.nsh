; MemoTrace Windows NSIS installer hooks (Tauri v2).
;
; Goals:
; 1. Never remove registry keys or user data during in-app updates ($UpdateMode = 1).
; 2. On normal uninstall ($UpdateMode <> 1), remove installer-memory registry keys
;    so no stale HKCU\Software\MemoTrace (or legacy HKCU\Software\github\MemoTrace)
;    entries remain even when the user keeps application data.
; 3. When the user checks the delete-app-data checkbox ($DeleteAppDataCheckboxState = 1)
;    on normal uninstall (or passes /DELETEAPPDATA), also remove MemoTrace's own
;    %LOCALAPPDATA%\MemoTrace\bootstrap.json and %LOCALAPPDATA%\MemoTrace\workspace
;    in addition to Tauri's built-in %LOCALAPPDATA%\${BUNDLEID} (WebView2 cache),
;    then remove %LOCALAPPDATA%\MemoTrace only if empty (non-recursive) so unrelated
;    files are never touched. Custom workspaces outside the default path are preserved.

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; Clean installer-memory registry entries unconditionally on non-update uninstall
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"

    DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"
    DeleteRegKey /ifempty HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"

    ; Clean legacy registry key written by earlier builds without bundle.publisher
    DeleteRegKey HKCU "Software\github\${PRODUCTNAME}"
    DeleteRegKey /ifempty HKCU "Software\github"

    ${If} $DeleteAppDataCheckboxState = 1
      SetShellVarContext current

      ; Remove MemoTrace bootstrap pointer and any leftover atomic temp files
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\bootstrap.json"
      Delete "$LOCALAPPDATA\${PRODUCTNAME}\.bootstrap.json.tmp.*"

      ; Remove MemoTrace default workspace (config.json, providers/, accounts/)
      RMDir /r "$LOCALAPPDATA\${PRODUCTNAME}\workspace"

      ; Remove default app directory only if completely empty
      RMDir "$LOCALAPPDATA\${PRODUCTNAME}"
    ${EndIf}

    ClearErrors
  ${EndIf}
!macroend
