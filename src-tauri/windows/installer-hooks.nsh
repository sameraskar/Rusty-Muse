; Rusty Muse installer hook:
; 1. Ensure the Rusty Muse Start Menu shortcut exists (even on /UPDATE
;    auto-updates where the default NSIS template skips shortcut creation) and
;    carries System.AppUserModel.ID = com.samer.musewrapper.
; 2. Replace legacy "Muse" shortcuts, uninstall entry, install folder and
;    autostart Run value from pre-beta.15 installs ONLY when they belong to
;    our own muse-wrapper.exe (never touching unrelated apps or shortcuts).
; 3. Notify Windows Shell (SHChangeNotify SHCNE_ASSOCCHANGED) so Explorer
;    flushes stale cached icons immediately after install or update.

!macro NSIS_HOOK_POSTINSTALL
  ; Remove legacy Start Menu shortcuts only when they target our old install.
  ${If} ${FileExists} "$SMPROGRAMS\Muse\Muse.lnk"
    !insertmacro IsShortcutTarget "$SMPROGRAMS\Muse\Muse.lnk" "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\Muse\Muse.lnk"
      Delete "$SMPROGRAMS\Muse\Muse.lnk"
      RMDir "$SMPROGRAMS\Muse"
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$SMPROGRAMS\Muse.lnk"
    !insertmacro IsShortcutTarget "$SMPROGRAMS\Muse.lnk" "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$SMPROGRAMS\Muse.lnk"
      Delete "$SMPROGRAMS\Muse.lnk"
    ${EndIf}
  ${EndIf}

  ; Guarantee the Rusty Muse Start Menu shortcut exists and carries our AUMID.
  ${If} $NoShortcutMode <> 1
    ${IfNot} ${FileExists} "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
      ${IfNot} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
        CreateShortCut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
  ${ElseIf} ${FileExists} "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    !insertmacro SetLnkAppUserModelId "$SMPROGRAMS\${PRODUCTNAME}.lnk"
  ${EndIf}

  ; Migrate a legacy Desktop shortcut only when it targets our old install.
  ${If} ${FileExists} "$DESKTOP\Muse.lnk"
    !insertmacro IsShortcutTarget "$DESKTOP\Muse.lnk" "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      !insertmacro UnpinShortcut "$DESKTOP\Muse.lnk"
      Delete "$DESKTOP\Muse.lnk"
      ${IfNot} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
        CreateShortCut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
    !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
  ${EndIf}

  ; Clean up the old pre-beta.15 install folder and Programs list entry when
  ; moving from %LOCALAPPDATA%\Muse to %LOCALAPPDATA%\Rusty Muse.
  ${If} $INSTDIR != "$LOCALAPPDATA\Muse"
    ${If} ${FileExists} "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
      Delete "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
      Delete "$LOCALAPPDATA\Muse\uninstall.exe"
      RMDir "$LOCALAPPDATA\Muse"
      DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Muse"
      DeleteRegKey HKCU "${MANUKEY}\Muse"
    ${Else}
      ReadRegStr $R8 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Muse" "DisplayIcon"
      ${If} $R8 == "$\"$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe$\""
      ${OrIf} $R8 == "$LOCALAPPDATA\Muse\${MAINBINARYNAME}.exe"
        DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Muse"
        DeleteRegKey HKCU "${MANUKEY}\Muse"
      ${EndIf}
    ${EndIf}
  ${EndIf}

  ; Drop any legacy "Muse" Run autostart value pointing to our exe; Rusty Muse
  ; recreates its "Rusty Muse" Run entry on startup if autostart is enabled.
  ReadRegStr $R8 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Muse"
  ${If} $R8 != ""
    ${StrLoc} $R9 "$R8" "${MAINBINARYNAME}.exe" ">"
    ${If} $R9 != ""
      DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Muse"
    ${EndIf}
  ${EndIf}

  ; Flush Windows Shell icon cache so Explorer shows the updated icon at once.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
