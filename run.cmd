@echo off
setlocal
if exist "%~dp0target\release\glassdesk.exe" (
    start "" "%~dp0target\release\glassdesk.exe" --wizard %*
) else (
    call "%~dp0build.cmd"
    if errorlevel 1 exit /b 1
    start "" "%~dp0target\release\glassdesk.exe" --wizard %*
)
