@echo off
setlocal
if exist "%LOCALAPPDATA%\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin" (
    set "PATH=%LOCALAPPDATA%\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin;%PATH%"
)
if exist "%USERPROFILE%\.cargo\bin" (
    set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
)

cargo build --release --locked --bin glassdesk
if errorlevel 1 exit /b 1

"%~dp0target\release\glassdesk.exe" --gen-samples "%~dp0samples"
if errorlevel 1 exit /b 1

cargo build --release --locked --bin GlassDesk-Setup --features installer-bundle
if errorlevel 1 exit /b 1

copy /Y "%~dp0target\release\GlassDesk-Setup.exe" "%~dp0GlassDesk-Setup.exe" >nul
echo Built GlassDesk-Setup.exe successfully.
