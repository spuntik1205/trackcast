; Setup wizard for Windows, based on the one of Tuner. Build it in this folder with:
;   makensis -DVERSION=0.1.0 -DEXE=trackcast.exe -DFFMPEG=ffmpeg -DOUTFILE=setup.exe trackcast.nsi
; FFMPEG is an unpacked FFmpeg build with bin\ffmpeg.exe, bin\ffprobe.exe and LICENSE.
; Add -DICON=trackcast.ico with assets/icon.png turned into an .ico.
;
; Installs for the current user only, so Windows does not ask for administrator rights.

Unicode true
; Setups with a custom icon built by NSIS 3.08 (Ubuntu 22.04) crash on start.
!if ${NSIS_PACKEDVERSION} < 0x0300B000
    !error "NSIS 3.11 or newer is needed"
!endif
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Trackcast"

Name "Trackcast"
OutFile "${OUTFILE}"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\Trackcast"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
SetCompressor /SOLID lzma
; Large enough to notice that ffmpeg.exe and ffprobe.exe are mostly the same.
SetCompressorDictSize 128
BrandingText "Trackcast ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Trackcast"
VIAddVersionKey "CompanyName" "Trackcast contributors"
VIAddVersionKey "FileDescription" "Trackcast Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Trackcast contributors"

!ifdef ICON
    !define MUI_ICON "${ICON}"
    !define MUI_UNICON "${ICON}"
!endif
!define MUI_WELCOMEFINISHPAGE_BITMAP "sidebar.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "sidebar.bmp"
!define MUI_ABORTWARNING
!define MUI_ABORTWARNING_TEXT "$(AbortText)"

!define MUI_WELCOMEPAGE_TITLE "$(WelcomeTitle)"
!define MUI_WELCOMEPAGE_TEXT "$(WelcomeText)"
!insertmacro MUI_PAGE_WELCOME
!define MUI_COMPONENTSPAGE_NODESC
!define MUI_COMPONENTSPAGE_TEXT_TOP "$(ComponentsTop)"
!define MUI_COMPONENTSPAGE_TEXT_COMPLIST "$(ComponentsList)"
!insertmacro MUI_PAGE_COMPONENTS
!define MUI_DIRECTORYPAGE_TEXT_TOP "$(DirectoryTop)"
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_PAGE_HEADER_SUBTEXT "$(InstallingSub)"
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TITLE "$(FinishTitle)"
!define MUI_FINISHPAGE_TEXT "$(FinishText)"
!define MUI_FINISHPAGE_RUN "$INSTDIR\trackcast.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(FinishRun)"
!insertmacro MUI_PAGE_FINISH

!define MUI_COMPONENTSPAGE_TEXT_TOP "$(UnComponentsTop)"
!define MUI_COMPONENTSPAGE_TEXT_COMPLIST "$(ComponentsList)"
!insertmacro MUI_UNPAGE_COMPONENTS
!define MUI_PAGE_HEADER_SUBTEXT "$(UninstallingSub)"
!insertmacro MUI_UNPAGE_INSTFILES

; The first language is used when Windows runs in neither.
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Czech"

!macro TEXT NAME ENGLISH CZECH
    LangString ${NAME} ${LANG_ENGLISH} "${ENGLISH}"
    LangString ${NAME} ${LANG_CZECH} "${CZECH}"
!macroend
!insertmacro TEXT WelcomeTitle "Welcome to Trackcast" "Vítej v Trackcastu"
!insertmacro TEXT WelcomeText "This will install Trackcast ${VERSION}, an app for making dubs, together with the FFmpeg it needs for videos.$\r$\n$\r$\nTrackcast is installed for your user account only and can be removed at any time from Windows Settings > Apps.$\r$\n$\r$\nClick Next to continue." "Nainstaluje se Trackcast ${VERSION}, aplikace na tvorbu dabingu, spolu s programem FFmpeg, který potřebuje pro práci s videem.$\r$\n$\r$\nTrackcast se instaluje jen pro tvůj uživatelský účet a kdykoli ho můžeš odebrat v Nastavení Windows > Aplikace.$\r$\n$\r$\nPokračuj tlačítkem Další."
; These replace texts of NSIS that are formal in Czech.
!insertmacro TEXT AbortText "Do you want to cancel the installation?" "Chceš instalaci zrušit?"
!insertmacro TEXT ComponentsTop "Choose what to install." "Vyber, co chceš nainstalovat."
!insertmacro TEXT ComponentsList "Components:" "Součásti:"
!insertmacro TEXT DirectoryTop "Trackcast will be installed in this folder. To choose another one, click Browse." "Trackcast se nainstaluje do této složky. Jinou vybereš tlačítkem Procházet."
!insertmacro TEXT InstallingSub "Wait while Trackcast is being installed." "Počkej, než se Trackcast nainstaluje."
!insertmacro TEXT UnComponentsTop "Choose what to remove." "Vyber, co chceš odebrat."
!insertmacro TEXT UninstallingSub "Wait while Trackcast is being removed." "Počkej, než se Trackcast odebere."
!insertmacro TEXT FinishTitle "Trackcast is installed" "Trackcast je nainstalovaný"
!insertmacro TEXT FinishText "You can start Trackcast from the Start menu." "Trackcast spustíš z nabídky Start."
!insertmacro TEXT FinishRun "Start Trackcast now" "Spustit Trackcast"
!insertmacro TEXT AppSection "Trackcast (required)" "Trackcast (povinné)"
!insertmacro TEXT DesktopSection "Desktop shortcut" "Zástupce na ploše"
!insertmacro TEXT DataSection "Delete my projects and settings" "Smazat moje projekty a nastavení"
!insertmacro TEXT StillRunning "Trackcast or its FFmpeg is still running. Close Trackcast, wait a moment, then try again." "Trackcast nebo jeho FFmpeg pořád běží. Zavři Trackcast, chvilku počkej a zkus to znovu."

; Waits up to 20 seconds for a running program to release its file, then asks the user to
; close Trackcast (or gives up when silent). FFmpeg can outlive Trackcast for a while.
!macro WAIT_UNTIL_CLOSED FILE
    StrCpy $1 0
    ${DoWhile} ${FileExists} "$INSTDIR\${FILE}"
        ClearErrors
        FileOpen $0 "$INSTDIR\${FILE}" a
        ${IfNot} ${Errors}
            FileClose $0
            ${ExitDo}
        ${EndIf}
        IntOp $1 $1 + 1
        ${If} $1 >= 40
            StrCpy $1 0
            MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(StillRunning)" /SD IDCANCEL IDRETRY +3
            SetErrorLevel 1
            Abort "$(StillRunning)"
        ${EndIf}
        Sleep 500
    ${Loop}
!macroend

Section "$(AppSection)" SecMain
    SectionIn RO
    !insertmacro WAIT_UNTIL_CLOSED "trackcast.exe"
    !insertmacro WAIT_UNTIL_CLOSED "ffmpeg.exe"
    !insertmacro WAIT_UNTIL_CLOSED "ffprobe.exe"
    SetOutPath "$INSTDIR"
    File "/oname=trackcast.exe" "${EXE}"
    File "/oname=License.txt" "../../LICENSE"
    ; Trackcast looks for FFmpeg in its own folder first.
    File "${FFMPEG}/bin/ffmpeg.exe"
    File "${FFMPEG}/bin/ffprobe.exe"
    File "/oname=FFmpeg license.txt" "${FFMPEG}/LICENSE"
    WriteUninstaller "$INSTDIR\uninstall.exe"
    CreateShortcut "$SMPROGRAMS\Trackcast.lnk" "$INSTDIR\trackcast.exe"

    WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "Trackcast"
    WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\trackcast.exe"
    WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Trackcast contributors"
    WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "https://github.com/spuntik1205/trackcast"
    WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
    WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
    ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
    IntFmt $0 "0x%08X" $0
    WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "$(DesktopSection)" SecDesktop
    ; A silent update must not bring back a shortcut the user deleted.
    ${IfNot} ${Silent}
        CreateShortcut "$DESKTOP\Trackcast.lnk" "$INSTDIR\trackcast.exe"
    ${EndIf}
SectionEnd

Section "un.$(AppSection)" UnMain
    SectionIn RO
    !insertmacro WAIT_UNTIL_CLOSED "trackcast.exe"
    !insertmacro WAIT_UNTIL_CLOSED "ffmpeg.exe"
    !insertmacro WAIT_UNTIL_CLOSED "ffprobe.exe"
    Delete "$INSTDIR\trackcast.exe"
    Delete "$INSTDIR\License.txt"
    Delete "$INSTDIR\ffmpeg.exe"
    Delete "$INSTDIR\ffprobe.exe"
    Delete "$INSTDIR\FFmpeg license.txt"
    Delete "$INSTDIR\uninstall.exe"
    RMDir "$INSTDIR"
    Delete "$SMPROGRAMS\Trackcast.lnk"
    Delete "$DESKTOP\Trackcast.lnk"
    DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd

Section /o "un.$(DataSection)" UnData
    RMDir /r "$APPDATA\trackcast"
SectionEnd
