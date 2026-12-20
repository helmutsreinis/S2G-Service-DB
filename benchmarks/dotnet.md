# .NET 10 client compatibility and latency

Windows, .NET SDK 11.0.101 compiling for net10.0, runtime 10.0.16, local Rust release server at 764a961. The harness resolves PulseDB.Data 0.1.0-preview.1 and its transitive PulseDB.Client dependency from a local NuGet feed. It uses no external database. See the [build and test commands](../drivers/dotnet/README.md).

Three independent harness launches created fresh stores and verified every timed reply. Each row uses one warmed loopback TLS session, 30 warm-up calls and 500 sequential calls. Times are microseconds per request including client decoding and result checks. Each cell gives p50 / p95. Connection setup and authentication are excluded.

| Operation | Run 1 | Run 2 | Run 3 |
| --- | ---: | ---: | ---: |
| Typed primary key read | 242.4 / 311.6 | 182.3 / 248.7 | 230.7 / 298.7 |
| Parameterized SQL | 217.6 / 298.2 | 189.8 / 261.5 | 223.8 / 304.3 |
| Prepared SQL | 202.8 / 274.3 | 185.5 / 249.3 | 213.6 / 289.8 |
| Prepared ADO.NET reader | 221.0 / 313.7 | 210.9 / 287.5 | 223.2 / 320.7 |

The two SQL cases project price only. The typed read and ADO.NET reader fetch a wider row. These are warm single-row measurements. They do not measure throughput under contention or represent a remote deployment.

## Compatibility checks

- The typed harness covers exact decimal patches, preservation of other fields, delete preview, restricted identities, transaction cleanup, bulk receipt replay, 64-bit IDs, multi-page results, early stream exit, statement cache eviction and rejection of an untrusted pin.
- A separate local TLS peer fragments headers and bodies, sends oversized, mismatched and truncated responses, drops a COMMIT reply and exercises in-flight cancellation. Uncertain outcomes must close the lease and report UNKNOWN.
- ADO.NET exercises provider factory registration, redaction after login, sync and async readers, input parameters, prepared commands, DataTable.Load, null values, scalar and affected-row results, commit and rollback.
- The Rust dispatcher delivers a real signed insert to the ASP.NET Core example. Additional checks cover tampering, malformed signatures, timestamps outside the window, rotation, duplicate retries after reopening the inbox, conflicting bodies and eight concurrent retries.
- The separate Rust protocol, streams, transactions and webhooks integration suites passed 28 tests. Run `cargo test --locked --features ui --test protocol --test streams --test transactions --test webhooks` after preparing UI assets.

The preview was tested on Windows. Linux, an SDK 10-only installation, arbitrary decimal precision, production key management and filesystem power-loss behavior of the sample inbox remain unqualified.
