@echo off
setlocal
cd /d "%~dp0.."
set "HARBOR_VS="
for /f "usebackq delims=" %%I in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`) do set "HARBOR_VS=%%I"
if not defined HARBOR_VS (
  echo Windows x64 C++ Build Tools and Windows SDK are required.
  exit /b 1
)
call "%HARBOR_VS%\VC\Auxiliary\Build\vcvars64.bat" >nul
if errorlevel 1 exit /b 1
if not exist native\bin mkdir native\bin
cl /nologo /std:c++17 /EHsc /O2 /MT /utf-8 /DUNICODE /D_UNICODE native\shell-drag.cpp /Fonative\bin\shell-drag.obj /Fenative\bin\HarborDrag.exe /link ole32.lib shell32.lib user32.lib uuid.lib
