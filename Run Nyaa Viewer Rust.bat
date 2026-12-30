@echo off
setlocal
cd /d "%~dp0"

powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\dev.ps1"
set "launchExitCode=%ERRORLEVEL%"

if not "%launchExitCode%"=="0" (
    echo.
    echo Nyaa Viewer Rust exited with code %launchExitCode%.
    pause
)

exit /b %launchExitCode%
