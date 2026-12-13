@echo off
title Build ObsidianBlack 2.0 (.exe for En Croissant)
echo ============================================================
echo   Building ObsidianBlack 2.0 (Strict Black-Only Engine)
echo ============================================================
echo.

where cargo >nul 2>nul
if %errorlevel% neq 0 (
    echo [ERROR] Rust (cargo) is not installed on this PC!
    echo.
    echo Please install Rust first from: https://rustup.rs/
    echo Or run this command in PowerShell:
    echo   winget install Rustlang.Rustup
    echo.
    pause
    exit /b 1
)

echo Compiling with native CPU optimizations (AVX2 / BMI2 PEXT)...
set RUSTFLAGS=-C target-cpu=native
cargo build --release

if %errorlevel% neq 0 (
    echo.
    echo [ERROR] Build failed! Check messages above.
    pause
    exit /b 1
)

copy /Y target\release\obsidian_black.exe obsidian_black.exe >nul
echo.
echo ============================================================
echo   SUCCESS! Created: obsidian_black.exe
echo   You can now add obsidian_black.exe into En Croissant!
echo ============================================================
echo.
pause
