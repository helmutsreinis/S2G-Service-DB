@echo off
rem Optional project-local toolchain. A normal rustup installation also works.
if exist "%~dp0..\.tools\cargo\bin\cargo.exe" (
  set "CARGO_HOME=%~dp0..\.tools\cargo"
  set "RUSTUP_HOME=%~dp0..\.tools\rustup"
  set "PATH=%~dp0..\.tools\cargo\bin;%PATH%"
)
