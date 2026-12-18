# Native release verification

Tested 18 December 2026 against the engine in [26da01e](https://github.com/helmutsreinis/S2G-Service-DB/commit/26da01ed60bfbe5a0ca07dba9c11ea0b4a694f6c). Later assertions extend coverage without changing the engine. All tests use synthetic stores.

| Check | Windows x64 | Ubuntu 24.04 x86-64 on WSL |
| --- | --- | --- |
| Rust 1.100.1, formatting and Clippy with warnings denied | Passed | Passed |
| Locked npm install, TypeScript check, production bundle | Node 22.15.1, npm 11 | Node 22.22.2, npm 10 |
| Release scripts, native server, CLI and benchmark executable | Passed | Passed |
| Final suite including bundled console route and packaged server | 16 passed, 0 failed | 16 passed, 0 failed |
| Embedded example with default features disabled | Passed | Passed |
| Standalone stdio and Streamable HTTP MCP clients | Passed | Passed |
| Browser sign-in, browse, SQL, users, sign-out | Chrome at 1340 and 390 px | Browser unverified |
| Offline init, seed, checkpoint, backup, restore, check with empty PATH | Passed | Passed |
| Opt-in log benchmark, ignored by ordinary test runs | Ran separately | Ran separately |

The release builds used separate source directories on each platform. Windows used cached locked dependencies in a fresh build directory. Ubuntu used a dedicated build directory with a separate Rust installation. These are development machines, not newly provisioned OS images. No .NET executable is part of the build scripts or runtime. The Linux server linked the system loader, libc, libm and libgcc_s. Child servers and CLI queries ran with an empty PATH. The console is served from the bundled assets. Browser automation itself requires Node.js and Chrome.

## Reproduce the final suite

Run the release script in the [README](../README.md). To explicitly target the packaged server for the whole suite in Windows Command Prompt run

```bat
call scripts\dev.cmd
set "PULSE_TEST_SERVER=%CD%\target\package\pulsedb.exe"
cargo test --locked --workspace --features ui
set "PULSE_TEST_SERVER="
```

On Linux run

```sh
PULSE_TEST_SERVER="$PWD/target/package/pulsedb" cargo test --locked --workspace --features ui
```

The packaged protocol regression verifies both the five-table counts and the recovered keys. Customer 1, address 401, orders 11 and 12, items 101–103 and payments 301–302 are gone. Customer 2, order 13, item 104 and shared product 42 remain. The test reads the base64 attachment via MCP before the delete and checks the full set of deletion events after termination. The retry case forces a 503, terminates the child and verifies the repeated request with the original ID, payload and a valid signature.

Two further recovery tests use six writers issuing 144 distinct mutations and duplicate retries, then check every row and the committed event count after restart. Separate file-damage checks reject a corrupt external value and an invalid checkpoint. These are deliberately scoped tests. Full power loss, disk exhaustion, hostile inputs, clean-machine installation and sustained resource limits have not been qualified. There is no optional C# project to test. Docker and Compose were unavailable.

See the [workload notes and raw measurements](../benchmarks/README.md) for reproduction commands and caveats.
