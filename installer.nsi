Unicode true
Name "Document Mailer"
OutFile "${SETUP_FILE}"
InstallDir "$LOCALAPPDATA\Programs\DocumentMailer"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"

Function .onInit
    ${IfNot} ${RunningX64}
        MessageBox MB_ICONSTOP "Требуется 64-разрядная Windows."
        Abort
    ${EndIf}
    SetShellVarContext current
FunctionEnd

Section
    SetOutPath "$INSTDIR"
    Delete "$INSTDIR\engines\WordCraft\wordcraft.exe"
    Delete "$INSTDIR\engines\WordCraft\wordcraft-cli.exe"
    File /r "${PACKAGE_DIR}\*"
    WriteUninstaller "$INSTDIR\Uninstall.exe"

    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/PACKAGECHECK" $1
    IfErrors register
    Goto finish
    register:
        CreateShortCut "$SMPROGRAMS\Подготовка документов.lnk" "$INSTDIR\document-mailer.exe"
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "DisplayName" "Подготовка документов"
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "DisplayVersion" "${APP_VERSION}"
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "UninstallString" '"$INSTDIR\Uninstall.exe"'
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "DisplayIcon" "$INSTDIR\document-mailer.exe"
        WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "NoModify" 1
        WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer" "NoRepair" 1
    finish:
SectionEnd

Section "Uninstall"
    SetShellVarContext current
    Delete "$SMPROGRAMS\Подготовка документов.lnk"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DocumentMailer"
    Delete "$INSTDIR\document-mailer.exe"
    Delete "$INSTDIR\README.md"
    Delete "$INSTDIR\Uninstall.exe"
    Delete "$INSTDIR\engines\WordCraft\wordcraft-cli.exe"
    Delete "$INSTDIR\engines\WordCraft\wordcraft.exe"
    Delete "$INSTDIR\engines\WordCraft\LICENSE*"
    Delete "$INSTDIR\engines\WordCraft\NOTICE"
    Delete "$INSTDIR\engines\WordCraft\ATTRIBUTION.md"
    Delete "$INSTDIR\engines\WordCraft\OFL-*.txt"
    Delete "$INSTDIR\engines\WordCraft\*.dll"
    Delete "$INSTDIR\engines\GridCraft\gridcraft-cli.exe"
    Delete "$INSTDIR\engines\GridCraft\LICENSE*"
    Delete "$INSTDIR\engines\GridCraft\NOTICE"
    Delete "$INSTDIR\engines\GridCraft\ATTRIBUTION.md"
    Delete "$INSTDIR\engines\GridCraft\OFL-*.txt"
    Delete "$INSTDIR\engines\GridCraft\*.dll"
    Delete "$INSTDIR\licenses\WordCraft\LICENSE*"
    Delete "$INSTDIR\licenses\WordCraft\NOTICE"
    Delete "$INSTDIR\licenses\WordCraft\ATTRIBUTION.md"
    Delete "$INSTDIR\licenses\WordCraft\OFL-*.txt"
    RMDir "$INSTDIR\licenses\WordCraft"
    Delete "$INSTDIR\licenses\PdfPreview\*"
    RMDir "$INSTDIR\licenses\PdfPreview"
    RMDir "$INSTDIR\licenses"
    RMDir "$INSTDIR\engines\WordCraft"
    RMDir "$INSTDIR\engines\GridCraft"
    RMDir "$INSTDIR\engines"
    RMDir "$INSTDIR"
SectionEnd
