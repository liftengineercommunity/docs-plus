@echo off
setlocal
set "BUILD_EXIT=0"

rem Run from the repository root even when launched from another folder.
pushd "%~dp0"
if errorlevel 1 goto :directory_error

for %%T in (git node pnpm cargo) do (
    where.exe %%T >nul 2>&1
    if errorlevel 1 (
        echo Required command not found: %%T
        echo Install the prerequisites in README.md and try again.
        set "BUILD_EXIT=1"
        goto :finish
    )
)

rem Keep these three commands in the same order as the common steps in README.md.
set "BUILD_STEP=Install desktop dependencies"
echo [1/3] %BUILD_STEP%
call pnpm --dir apps/desktop install --frozen-lockfile
if errorlevel 1 goto :build_error

set "BUILD_STEP=Build desktop app"
echo [2/3] %BUILD_STEP%
call pnpm --dir apps/desktop tauri build --no-bundle
if errorlevel 1 goto :build_error

set "BUILD_STEP=Build command-line tool"
echo [3/3] %BUILD_STEP%
cargo build --locked --release -p docs-plus
if errorlevel 1 goto :build_error

echo.
echo Build completed successfully.
echo Desktop app: target\release\docs-plus-desktop.exe
echo Command-line tool: target\release\docs-plus.exe
goto :finish

:build_error
set "BUILD_EXIT=%ERRORLEVEL%"
echo.
echo Build failed: %BUILD_STEP% (exit code %BUILD_EXIT%).
echo Check the error above or README.md.

:finish
popd
goto :exit

:directory_error
echo Could not open the repository folder.
set "BUILD_EXIT=1"

:exit
if /i not "%~1"=="--no-pause" pause
exit /b %BUILD_EXIT%
