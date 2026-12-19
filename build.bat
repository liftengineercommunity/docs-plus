@echo off
setlocal
set "BUILD_EXIT=0"

rem Run from the repository root even when launched from another folder.
pushd "%~dp0"
if errorlevel 1 goto :directory_error

where.exe cargo >nul 2>&1
if errorlevel 1 (
    echo Cargo was not found. See Developments.md for source builds.
    set "BUILD_EXIT=1"
    goto :finish
)

rem Equivalent to make release in Developments.md.
echo Building docs-plus CLI in release mode...
cargo build --release
if errorlevel 1 goto :build_error

echo.
echo Build completed successfully.
echo Command-line tool: target\release\docs-plus.exe
goto :finish

:build_error
set "BUILD_EXIT=%ERRORLEVEL%"
echo.
echo Build failed (exit code %BUILD_EXIT%).
echo Check the error above.

:finish
popd
goto :exit

:directory_error
echo Could not open the repository folder.
set "BUILD_EXIT=1"

:exit
if /i not "%~1"=="--no-pause" pause
exit /b %BUILD_EXIT%
