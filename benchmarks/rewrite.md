# Online column rewrite under concurrent writes

Run `cargo run --locked --release --features ui --example rewrite` from the workspace root. Each case creates a disposable Windows store and checkpoints 32,768 rows. It starts an asynchronous ADD COLUMN with a required integer default while each independent writer inserts 32 batches of 64 rows. No external database is used.

The timer starts just after the barrier and includes job admission, polling and durable publication. Writer p95 measures the end-to-end batch command, excluding input generation. The harness waits for all writers, shuts down, reopens and checks the durable job result, total row count with the new default, and sum of the original numeric column. A final poll can lag publication. Writes acknowledged by then may have completed before the scan started or after it committed.

## Publication behavior

Early development builds returned CONFLICT in the eight-writer case, including a version limited to eight extra reconciliation passes. A group can append more than 256 events before the worker reacquires the writer lock. The final implementation drops that lock for up to 64 additional passes. It retains the original limit of 256 changed keys during final locked validation. Exceeding bounded history or encountering incompatible metadata can still require a retry.

With the workspace build and tests also active, all 12 final cases passed. Eight-writer job times were 167.23, 380.56 and 376.52 ms. Batch p95 was 5.66, 8.51 and 6.92 ms respectively. The worker recorded 8, 0 and 0 extra rounds. Zero means no extra pass after the initial catch-up. A slower scan can let more writes finish before that initial pass.

## Separate release runs

After the workspace suite finished, three new stores per writer count produced the following results. Each cell lists the three trials in order.

| Writers | Added rows per trial | Job elapsed ms | Batch p95 ms | Extra passes |
| ---: | ---: | --- | --- | --- |
| 0 | 0 | 89.96 / 78.25 / 76.39 | — | 0 / 0 / 0 |
| 1 | 2,048 | 92.63 / 90.07 / 93.77 | 2.04 / 2.09 / 1.79 | 0 / 0 / 0 |
| 4 | 8,192 | 107.44 / 108.71 / 104.95 | 3.42 / 3.27 / 3.40 | 1 / 1 / 1 |
| 8 | 16,384 | 169.80 / 168.96 / 169.22 | 5.71 / 5.72 / 5.74 | 6 / 7 / 9 |

All writes were acknowledged by the terminal poll in every trial. All 12 jobs completed and passed reopen checks. The median eight-writer time was 169.22 ms. A finite insert burst can drain before publication. This experiment does not establish a bound for continuous writes, large external fields or checkpoint overlap.

The [recovery tests](../src/faults.rs) also stage interrupted requests in a checkpoint and a WAL continuation, check stale resume rejection and exercise updates and deletes during rewrites. See [job recovery and limits](../docs/migrations.md#resuming-a-job-after-restart).
