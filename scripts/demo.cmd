@echo off
setlocal
cd /d "%~dp0.."
call scripts\dev.cmd
cargo test --locked --test protocol -- --nocapture
exit /b %errorlevel%
