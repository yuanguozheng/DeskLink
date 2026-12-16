@echo off
setlocal
cd /d "%~dp0"
if /i not "%CD%"=="%USERPROFILE%\DeskLink" (
  echo Move the DeskLink folder to "%USERPROFILE%\DeskLink" to run the host.
  pause
  exit /b 1
)
DeskLink.exe --server
if errorlevel 1 pause
