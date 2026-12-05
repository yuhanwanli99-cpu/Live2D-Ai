@echo off
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" -SourceDir "%~dp0"
set RC=%ERRORLEVEL%
if not "%RC%"=="0" (
  echo.
  echo 安装未完成（退出码 %RC%）。请阅读上面的提示后重试。
  pause
)
exit /b %RC%
