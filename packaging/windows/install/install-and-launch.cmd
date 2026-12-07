@echo off
setlocal
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1"
set "RC=%ERRORLEVEL%"
if "%RC%"=="4" goto installed_with_warning
if "%RC%"=="7" goto installed_with_warning
if "%RC%"=="0" exit /b 0
echo Installation failed. Read the message above and try again.
pause
exit /b %RC%

:installed_with_warning
echo Installation completed. Read the message above for the remaining step.
pause
exit /b 0
