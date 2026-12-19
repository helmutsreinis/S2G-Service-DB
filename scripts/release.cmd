@echo off
setlocal
cd /d "%~dp0.."
call scripts\dev.cmd
call npm.cmd --prefix ui\management ci --ignore-scripts --no-audit --no-fund || exit /b 1
call npm.cmd --prefix ui\management run build || exit /b 1
node ui/management/node_modules/typescript/bin/tsc --strict --noEmit --target es2022 --module nodenext tests/node-driver-types.mts || exit /b 1
cargo fmt --all --check || exit /b 1
cargo clippy --locked --workspace --all-targets --features ui -- -D warnings || exit /b 1
cargo test --locked --workspace --features ui || exit /b 1
cargo build --locked --workspace --release --features ui --bins || exit /b 1
if not exist target\package mkdir target\package
for %%f in (pulsedb pulsedb-cli pulsedb-bench) do copy /y target\release\%%f.exe target\package\ >nul || exit /b 1
for %%f in (README.md IMPLEMENTATION_STATUS.md) do copy /y %%f target\package\ >nul || exit /b 1
if not exist target\package\docs mkdir target\package\docs
if not exist target\package\benchmarks mkdir target\package\benchmarks
if not exist target\package\examples mkdir target\package\examples
if not exist target\package\tests mkdir target\package\tests
if not exist target\package\examples\storefront mkdir target\package\examples\storefront
if not exist target\package\drivers\node mkdir target\package\drivers\node
for %%f in (index.mjs index.d.mts README.md) do copy /y drivers\node\%%f target\package\drivers\node\ >nul || exit /b 1
for %%f in (node-driver.mjs checkout.mjs) do copy /y tests\%%f target\package\tests\ >nul || exit /b 1
copy /y benchmarks\atomic.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\stock.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\checkout.mjs target\package\benchmarks\ >nul || exit /b 1
for %%f in (README.md app.js checkout.mjs demo.mjs index.html server.mjs studio.mjs style.css) do copy /y examples\storefront\%%f target\package\examples\storefront\ >nul || exit /b 1
copy /y tests\storefront.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\rotation.mjs target\package\tests\ >nul || exit /b 1
copy /y benchmarks\rotation.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y examples\website.mjs target\package\examples\ >nul || exit /b 1
copy /y tests\website.mjs target\package\tests\ >nul || exit /b 1
copy /y examples\market.mjs target\package\examples\ >nul || exit /b 1
copy /y tests\market.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\webhook-server.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\webhook-recovery.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\webhook-flow.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\publication-compat.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\policy-compat.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\audit-compat.mjs target\package\tests\ >nul || exit /b 1
copy /y tests\webhook-tenants.mjs target\package\tests\ >nul || exit /b 1
copy /y benchmarks\traffic.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\publication.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\transactions.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\security.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\audit.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\tenant-hooks.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y benchmarks\workers.mjs target\package\benchmarks\ >nul || exit /b 1
copy /y docs\*.md target\package\docs\ >nul || exit /b 1
for %%f in (benchmarks\*.md benchmarks\compaction.json benchmarks\*.jsonl benchmarks\*.txt) do copy /y %%f target\package\benchmarks\ >nul || exit /b 1
set "PULSE_TEST_SERVER=%CD%\target\package\pulsedb.exe"
cargo test --locked --features ui --test protocol || exit /b 1
node target\package\tests\website.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\node-driver.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\checkout.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\storefront.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\market.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\webhook-recovery.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\webhook-flow.mjs target\package\pulsedb.exe || exit /b 1
node target\package\tests\webhook-tenants.mjs target\package\pulsedb.exe || exit /b 1
echo Ready in target\package
