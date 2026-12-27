@echo off
setlocal
cd /d "%~dp0launcher"

where cargo >nul 2>nul || (echo Install Rust first: https://rustup.rs & pause & exit /b 1)
where bun >nul 2>nul || (echo Install Bun first: https://bun.sh & pause & exit /b 1)

call bun install && call bun tauri build --no-bundle || (echo. & echo The build failed. & pause & exit /b 1)

explorer /select,"%cd%\src-tauri\target\release\xbox-eos.exe"
exit /b 0
