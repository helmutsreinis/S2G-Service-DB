# Native release verification

Tested 18 December 2026. All tests use synthetic stores. The latest pass extends the original 16 tests with four coordinator and storage fault cases, two transaction cases, two consumer and retention cases, offline compaction, one native protocol case and one benchmark scheduling test. Counts describe distinct passing tests on each platform. The embedded run exercises the shared tests again without the four network cases or the standalone load driver's scheduling test.

| Check | Windows x64 | Ubuntu 24.04 x86-64 on WSL |
| --- | --- | --- |
| Rust 1.100.1, formatting and Clippy with warnings denied | Passed | Passed |
| Locked npm install, TypeScript check, production bundle | Node 22.15.1, npm 11 | Node 22.22.2, npm 10 |
| Release scripts, native server, CLI and benchmark executable | Passed | Passed |
| Final suite including bundled console route and packaged server | 27 passed, 0 failed | 27 passed, 0 failed |
| Tests with default features disabled | 22 passed, 0 failed | 22 passed, 0 failed |
| Embedded example with default features disabled | Passed | Passed |
| Standalone stdio and Streamable HTTP MCP clients | Passed | Passed |
| Browser sign-in, browse, SQL, write timing, users, sign-out | Chrome at 1340 and 390 px | Browser unverified |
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

The native protocol test checks that ordinary users and administrators in explicit transactions cannot trigger a checkpoint. It then uses an administrator to publish a checkpoint, writes another row over TLS, terminates the child and verifies the recovered sequence. The scheduled driver checks the full event count and changed keys after each run. Its unit test covers scheduling arithmetic and percentile ranks.

The update also checks a PC01 checkpoint built using the previous Windows release. The new server opened it and built a compacted copy. The earlier binary successfully checked that copy. Enabling consumer positions or bounded event retention is a format upgrade. Keep a backup before enabling either option.

The packaged protocol regression verifies both the five-table counts and the recovered keys. Customer 1, address 401, orders 11 and 12, items 101–103 and payments 301–302 are gone. Customer 2, order 13, item 104 and shared product 42 remain. The test reads the base64 attachment via MCP before the delete and checks the full set of deletion events after termination. The retry case forces a 503, terminates the child and verifies the repeated request with the original ID, payload and a valid signature.

Two further recovery tests use six writers issuing 144 distinct mutations and duplicate retries, then check every row and the committed event count after restart. Separate file-damage checks reject a corrupt external value and an invalid checkpoint. These are deliberately scoped tests. Full power loss, disk exhaustion, hostile inputs, clean-machine installation and sustained resource limits have not been qualified. There is no optional C# project to test. Docker and Compose were unavailable.

The coordinator tests hold the writer lock and queue jobs deterministically. They cover same-group duplicate receipts, uniqueness conflicts, splitting a group at a byte boundary, and withholding a dependent rejection if the sync outcome is unknown. The storage tests inject a partial final frame, simulate a sync failure, interrupt after successful synchronization, and interrupt either side of manifest publication. Fault injection is compiled only for unit tests. The sync simulation skips the flush after writing a complete frame. It cannot predict which bytes would survive a real device failure.

See the [write experiments](../benchmarks/writes.md) and [original workload notes](../benchmarks/README.md) for reproduction commands and caveats.
