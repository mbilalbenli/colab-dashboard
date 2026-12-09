@echo off
setlocal enabledelayedexpansion

set "ROOT_DIR=%~dp0"
set "BIN_PATH=%ROOT_DIR%src-tauri\target\release\colab-dashboard.exe"
set "UI_DIST=%ROOT_DIR%ui\dist\index.html"
set "STAMP_FILE=%ROOT_DIR%src-tauri\target\release\.build-rev"

if /I "%~1"=="--rebuild" goto :build
if not exist "%BIN_PATH%" goto :build
if not exist "%UI_DIST%" goto :build

where git >nul 2>nul
if %errorlevel%==0 (
    for /f "delims=" %%i in ('git -C "%ROOT_DIR%" rev-parse HEAD 2^>nul') do set "CUR_REV=%%i"
    for /f "delims=" %%s in ('git -C "%ROOT_DIR%" status --porcelain -- src-tauri ui/src ui/package.json colab-workers 2^>nul') do set "DIRTY=1"
    if defined DIRTY goto :build
    if not exist "%STAMP_FILE%" goto :build
    set /p BUILT_REV=<"%STAMP_FILE%"
    if not "!CUR_REV!"=="!BUILT_REV!" goto :build
)
goto :launch

:build
echo [run] Build is missing or out of date — rebuilding via scripts\setup.ps1...
powershell -NoProfile -ExecutionPolicy Bypass -File "%ROOT_DIR%scripts\setup.ps1"
if errorlevel 1 (
    echo [error] Setup/build failed.
    pause
    exit /b 1
)
where git >nul 2>nul
if %errorlevel%==0 (
    for /f "delims=" %%i in ('git -C "%ROOT_DIR%" rev-parse HEAD 2^>nul') do (
        if not exist "%ROOT_DIR%src-tauri\target\release" mkdir "%ROOT_DIR%src-tauri\target\release"
        > "%STAMP_FILE%" echo %%i
    )
)

:launch
echo [run] Launching Colab Dashboard...
start "" "%BIN_PATH%"
endlocal
