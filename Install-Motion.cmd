@echo off
setlocal
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0tools\install-motion.ps1"
set "result=%ERRORLEVEL%"
pause
exit /b %result%
