@echo off
setlocal
cd /d "%~dp0.."
call scripts\dev.cmd
call npm.cmd --prefix ui\management ci --ignore-scripts --no-audit --no-fund || exit /b 1
call npm.cmd --prefix ui\management run build || exit /b 1
cargo fmt --all --check || exit /b 1
cargo clippy --locked --workspace --all-targets --features ui -- -D warnings || exit /b 1
cargo test --locked --workspace --features ui || exit /b 1
cargo build --locked --workspace --release --features ui --bins || exit /b 1
if not exist target\package mkdir target\package
for %%f in (pulsedb pulsedb-cli pulsedb-bench) do copy /y target\release\%%f.exe target\package\ >nul || exit /b 1
copy /y README.md target\package\ >nul || exit /b 1
set "PULSE_TEST_SERVER=%CD%\target\package\pulsedb.exe"
cargo test --locked --features ui --test protocol || exit /b 1
echo Ready in target\package
