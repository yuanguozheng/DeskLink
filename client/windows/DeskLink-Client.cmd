@echo off
setlocal
cd /d "%~dp0"
DeskLink.exe
if errorlevel 1 pause
