@echo off
rem Debug build + stack fix. Debug binaries overflow the default 1 MiB
rem main-thread stack during Rune UI init; editbin bumps the PE stack
rem reserve to 32 MiB. Re-run after every `check build -p buadive-app`.
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"
cd /d C:\Users\prate\Downloads\buadive
cargo build --locked -p buadive-app || exit /b 1
set "EDITBIN="
for /d %%d in ("C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\*") do set "EDITBIN=%%~fd\bin\Hostx64\x64\editbin.exe"
if defined EDITBIN "%EDITBIN%" /STACK:33554432 "target\debug\buadive.exe"
