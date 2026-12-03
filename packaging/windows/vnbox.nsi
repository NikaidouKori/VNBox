; VNBox Windows 安装包脚本 (NSIS 3 Unicode)
; 由 scripts/package-windows.ps1 调用并传入以下宏定义：
;   APP_VERSION      - 版本号（默认 0.1.0）
;   STAGE_DIR        - 打包暂存目录（包含 VNBox.exe、LICENSE、NOTICE 与 resources\）
;   OUTPUT_FILE      - 输出安装包完整路径
;   ICON_FILE        - 安装包图标路径
;   COMPRESSION_MODE - 压缩模式：lzma/ultra（默认，64MB 固实）、lzma/normal（16MB 固实）、lzma/fast（4MB 固实）、zlib

Unicode True
ManifestDPIAware true
ManifestSupportedOS all

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

!ifndef APP_NAME
  !define APP_NAME "VNBox"
!endif

!ifndef APP_VERSION
  !define APP_VERSION "0.1.0"
!endif

!ifndef APP_PUBLISHER
  !define APP_PUBLISHER "Kori"
!endif

!ifndef APP_EXE
  !define APP_EXE "VNBox.exe"
!endif

!ifndef STAGE_DIR
  !define STAGE_DIR "..\..\target\package\stage"
!endif

!ifndef OUTPUT_FILE
  !define OUTPUT_FILE "..\..\dist\VNBox-${APP_VERSION}-windows-x64-setup.exe"
!endif

!ifndef ICON_FILE
  !define ICON_FILE "..\..\crates\vnbox-gpui\assets\app.ico"
!endif

!ifndef COMPRESSION_MODE
  !define COMPRESSION_MODE "lzma/ultra"
!endif

; 固定卸载注册表键（与原 Inno Setup AppId 保持一致便于识别）
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\{7B6E3C2A-8F41-4D95-9C64-2B8D4E1F5A09}"

; ---------------------------------------------------------------------------
; 压缩设置
; ---------------------------------------------------------------------------
!if "${COMPRESSION_MODE}" == "zlib"
  SetCompressor /SOLID zlib
!else if "${COMPRESSION_MODE}" == "lzma/fast"
  SetCompressor /SOLID lzma
  SetCompressorDictSize 4
!else if "${COMPRESSION_MODE}" == "lzma/normal"
  SetCompressor /SOLID lzma
  SetCompressorDictSize 16
!else
  SetCompressor /SOLID lzma
  SetCompressorDictSize 64
!endif

; ---------------------------------------------------------------------------
; 基本属性
; ---------------------------------------------------------------------------
Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUTPUT_FILE}"
BrandingText "${APP_NAME} ${APP_VERSION}"

; 默认当前用户目录免 UAC 安装，同时支持从已安装记录自动复用目录
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"

; ---------------------------------------------------------------------------
; 版本信息（写入安装包 PE 资源）
; ---------------------------------------------------------------------------
VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey /LANG=2052 "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=2052 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=2052 "FileDescription" "${APP_NAME} 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "Copyright (C) ${APP_PUBLISHER}"

VIAddVersionKey /LANG=1033 "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=1033 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=1033 "FileDescription" "${APP_NAME} Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${APP_VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (C) ${APP_PUBLISHER}"

; ---------------------------------------------------------------------------
; Modern UI 2 配置
; ---------------------------------------------------------------------------
!define MUI_ABORTWARNING
!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"

!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(LaunchProgram)"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------------------
; 多语言文案
; ---------------------------------------------------------------------------
LangString SecCoreName ${LANG_SIMPCHINESE} "${APP_NAME} 主程序（必需）"
LangString SecCoreName ${LANG_ENGLISH} "${APP_NAME} Application (Required)"

LangString SecCoreDesc ${LANG_SIMPCHINESE} "安装 ${APP_NAME} 主程序与内置运行时资源。"
LangString SecCoreDesc ${LANG_ENGLISH} "Install ${APP_NAME} application and bundled runtime resources."

LangString SecDesktopName ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString SecDesktopName ${LANG_ENGLISH} "Create Desktop Shortcut"

LangString SecDesktopDesc ${LANG_SIMPCHINESE} "在桌面创建 ${APP_NAME} 快捷方式。"
LangString SecDesktopDesc ${LANG_ENGLISH} "Create a shortcut to ${APP_NAME} on the Desktop."

LangString LaunchProgram ${LANG_SIMPCHINESE} "启动 ${APP_NAME}"
LangString LaunchProgram ${LANG_ENGLISH} "Launch ${APP_NAME}"

LangString UninstallProgram ${LANG_SIMPCHINESE} "卸载 ${APP_NAME}"
LangString UninstallProgram ${LANG_ENGLISH} "Uninstall ${APP_NAME}"

LangString ErrNot64Bit ${LANG_SIMPCHINESE} "${APP_NAME} 仅支持 64 位 Windows 系统。"
LangString ErrNot64Bit ${LANG_ENGLISH} "${APP_NAME} requires 64-bit Windows."

LangString ConfirmRemoveUserData ${LANG_SIMPCHINESE} "是否同时删除 ${APP_NAME} 的用户数据（游戏库数据库、配置与缓存）？$\r$\n目录：$APPDATA\${APP_NAME}$\r$\n$\r$\n若计划日后重新安装或升级，请选择“否”。"
LangString ConfirmRemoveUserData ${LANG_ENGLISH} "Do you also want to delete your ${APP_NAME} user data (game library database, settings, and cache)?$\r$\nDirectory: $APPDATA\${APP_NAME}$\r$\n$\r$\nClick $\"No$\" if you plan to reinstall or upgrade later."

; ---------------------------------------------------------------------------
; 安装初始化
; ---------------------------------------------------------------------------
Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "$(ErrNot64Bit)"
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext current
FunctionEnd

Function un.onInit
  SetRegView 64
  SetShellVarContext current
FunctionEnd

; ---------------------------------------------------------------------------
; 安装区段
; ---------------------------------------------------------------------------
Section "$(SecCoreName)" SecCore
  SectionIn RO

  ; 覆盖安装前清理旧版内置检索索引，避免无索引安装包升级后残留旧数据
  RMDir /r "$INSTDIR\resources\vn_search"

  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*.*"

  ; 开始菜单快捷方式
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\$(UninstallProgram).lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; 写入卸载程序与“应用和功能”注册表信息
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "$(SecDesktopName)" SecDesktop
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "$(SecCoreDesc)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(SecDesktopDesc)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ---------------------------------------------------------------------------
; 卸载区段
; ---------------------------------------------------------------------------
Section "Uninstall"
  ; 删除快捷方式
  Delete "$DESKTOP\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\${APP_NAME}.lnk"
  Delete "$SMPROGRAMS\${APP_NAME}\$(UninstallProgram).lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"

  ; 删除程序与资源文件
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\NOTICE"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\resources"
  RMDir /r "$INSTDIR\licenses"
  RMDir "$INSTDIR"

  ; 清理卸载注册表项
  DeleteRegKey HKCU "${UNINST_KEY}"

  ; 卸载后询问是否删除用户数据（静默卸载时跳过）
  IfSilent skip_userdata
  IfFileExists "$APPDATA\${APP_NAME}\*.*" 0 skip_userdata
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(ConfirmRemoveUserData)" IDYES remove_userdata IDNO skip_userdata
  remove_userdata:
    RMDir /r "$APPDATA\${APP_NAME}"
  skip_userdata:
SectionEnd
