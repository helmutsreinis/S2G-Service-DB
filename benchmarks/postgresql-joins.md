# PulseDB vs PostgreSQL on join workloads

2 January 2027 · Windows x64 · AMD Ryzen 5 3600 · PostgreSQL 16.16 · Unreleased PulseDB build

**PulseDB had lower median latency on all 41 reads and lower p95 latency on 40.** The geometric means of committed UPDATE medians were within 1% when both engines used a full flush on C:. With Windows write-through, PostgreSQL completed the UPDATE faster. PulseDB finished an UPDATE and two reads faster in all eight cases under both settings.

[Read timings](#read-latency-by-query) · [Updates and reads](#one-update-and-two-reads) · [HDD results](#hdd-results) · [Repeat runs](#repeat-runs) · [Method](#method) · [CSV with SQL](postgresql-joins.csv)

## Read results

Each query ran for 120 measured rounds after six warmups. Each of the 41 queries carries equal weight. The two controls, repeat sessions and update tests are separate.

| Read set | PulseDB p50 wins | PulseDB p95 wins | PG / PulseDB p50 | PG / PulseDB p95 | Faster PulseDB calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Standard | 29/29 | 28/29 | 3.13× | 2.75× | 3,338 / 3,480 |
| Larger inputs | 12/12 | 12/12 | 6.11× | 5.03× | 1,424 / 1,440 |
| All reads | 41/41 | 40/41 | 3.81× | 3.28× | 4,762 / 4,920 |
| Excluding the million-pair count | 40/40 | 39/40 | 3.48× | 2.99× | 4,642 / 4,800 |

The ratio columns show geometric means of per-query latency ratios. Values above 1 favor PulseDB. The final column counts rounds in which PulseDB had lower latency than PostgreSQL for the same query.

**The largest outlier** was a pure COUNT over a million cross-joined pairs. PulseDB can multiply two input counts and still charge the full logical work. It took 0.405 ms against 55.181 ms on PostgreSQL. The query returned a single number. Its 136.13× ratio does not describe the cost of returning a million rows.

**PostgreSQL’s p95 win** came on the indexed join with 123 parents and 8,193 children. It took 0.505 ms against 0.554 ms for PulseDB at p95. PulseDB had the lower median, 0.312 ms against 0.371 ms. Client and connection overhead matter for these short requests.

## Read latency by query

Times are milliseconds. The p50 is the median. The p95 is the time by which 95% of requests finished. Lower values are better. The comparison column names the faster engine and divides the slower median by the faster one. PG means PostgreSQL. Calculations use unrounded samples.

### Indexed lookups and APPLY

These seven queries use up to 1,000 parents. PostgreSQL uses LATERAL for the corresponding APPLY operations.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Indexed join, 1,000 hits | 0.349 | 0.618 | PulseDB 1.77× | 0.534 | 0.886 | 120 |
| APPLY, 999 hits | 0.316 | 1.678 | PulseDB 5.32× | 0.492 | 1.991 | 120 |
| APPLY, 1,000 hits | 0.312 | 1.679 | PulseDB 5.39× | 0.423 | 1.941 | 120 |
| APPLY, 1,000 filtered out | 0.295 | 0.602 | PulseDB 2.04× | 0.438 | 0.754 | 120 |
| APPLY, outer WHERE selects one parent | 0.275 | 0.295 | PulseDB 1.07× | 0.418 | 0.453 | 105 |
| APPLY, one prefiltered parent | 0.305 | 0.315 | PulseDB 1.03× | 0.455 | 0.460 | 83 |
| Filtered indexed join, 1 of 1,000 | 0.296 | 0.326 | PulseDB 1.10× | 0.509 | 0.531 | 89 |

### Integer joins around 8,192 children

The inputs straddle an 8,192-row planning threshold. The last two queries have a secondary index.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Filtered hash, 123 × 8,192 | 0.341 | 1.244 | PulseDB 3.65× | 0.513 | 1.503 | 120 |
| Plain equality, 123 × 8,193 | 0.305 | 0.995 | PulseDB 3.26× | 0.476 | 1.223 | 119 |
| Filtered hash, 122 × 8,193 | 0.344 | 1.273 | PulseDB 3.70× | 0.583 | 1.521 | 120 |
| Filtered hash, 123 × 8,193 | 0.354 | 1.295 | PulseDB 3.65× | 0.569 | 1.742 | 120 |
| Filtered join, 1 of 123 parents | 0.259 | 0.862 | PulseDB 3.32× | 0.395 | 1.113 | 120 |
| One prefiltered parent × 8,193 | 0.274 | 0.846 | PulseDB 3.09× | 0.439 | 1.082 | 120 |
| Indexed join, 123 × 8,193 | 0.312 | 0.371 | PulseDB 1.19× | 0.554 | 0.505 | 103 |
| Filtered indexed join, 1 of 123 | 0.223 | 0.284 | PulseDB 1.27× | 0.305 | 0.372 | 114 |

### Wide text keys around 2 MiB

The fixture starts with 245 parents and 4,096 children. Extending one 378-byte key by a byte takes the estimated input beyond 2 MiB. The final two queries remove one parent. Only the last query uses a secondary index.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Exactly 2 MiB, filtered | 0.386 | 1.566 | PulseDB 4.06× | 0.630 | 2.262 | 120 |
| One byte over, filtered | 0.410 | 1.598 | PulseDB 3.90× | 0.746 | 2.342 | 119 |
| One byte over, plain | 0.337 | 1.392 | PulseDB 4.13× | 0.542 | 2.154 | 119 |
| One byte over, 244 parents | 0.384 | 1.548 | PulseDB 4.03× | 0.607 | 2.260 | 120 |
| One byte over, 244 parents with index | 0.414 | 0.542 | PulseDB 1.31× | 0.738 | 0.824 | 107 |

### Counts and highest IDs

The correlated and grouped queries return ordered results per parent. The count fixture contains 10,000 child rows.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY count, 99 parents | 0.676 | 2.413 | PulseDB 3.57× | 0.914 | 2.943 | 120 |
| APPLY count, 200 parents | 1.069 | 4.906 | PulseDB 4.59× | 1.390 | 6.070 | 120 |
| Grouped COUNT, 200 parents | 0.821 | 3.706 | PulseDB 4.51× | 1.026 | 4.322 | 120 |
| Highest ID, 200 parents | 2.818 | 16.289 | PulseDB 5.78× | 3.658 | 17.328 | 120 |
| Highest ID, 99 parents | 2.179 | 14.296 | PulseDB 6.56× | 2.788 | 14.869 | 120 |
| Grouped MAX, 200 parents | 0.983 | 3.787 | PulseDB 3.85× | 1.338 | 4.267 | 120 |

### Cross joins

Both queries return one count. The second filters the first input to a single parent.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cross join, 1 million pairs | 0.405 | 55.181 | PulseDB 136.13× | 0.513 | 63.896 | 120 |
| Cross join, 1 of 1,001 parents | 0.253 | 0.351 | PulseDB 1.39× | 0.356 | 0.585 | 110 |

### Seven joins on 46 parents

Each of seven LEFT JOINs looks up a child using the same parent ID. The query counts the output rows.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Seven unique-key joins, 46 parents | 0.305 | 0.336 | PulseDB 1.10× | 0.450 | 0.467 | 110 |

## Larger inputs

### APPLY on 10,000 parents

Of 10,000 parents, 8,000 have a matching child. The three filters keep all, half or none of those hits.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 8,000 qualify | 0.430 | 13.147 | PulseDB 30.55× | 0.577 | 14.163 | 120 |
| APPLY, 4,000 qualify | 0.492 | 12.909 | PulseDB 26.24× | 0.638 | 14.827 | 120 |
| APPLY, all rejected | 0.549 | 3.842 | PulseDB 7.00× | 0.761 | 4.469 | 120 |

### Duplicate keys on 1,000 parents

Of 1,000 parents, 800 have three children each. Two children per matching parent pass the filter. With 200 unmatched parents the LEFT JOIN count is 1,800.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Duplicate integer keys | 0.625 | 1.188 | PulseDB 1.90× | 0.979 | 1.671 | 119 |
| Duplicate text keys | 0.779 | 2.162 | PulseDB 2.77× | 1.267 | 2.779 | 120 |

### Seven linked joins on 10,000 parents

Each join uses the previous child’s next ID. The query counts 10,000 parents and 7,994 matches at the seventh child.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Seven linked joins | 19.148 | 20.946 | PulseDB 1.09× | 23.928 | 28.790 | 105 |

### 12,288 children with uniform or skewed keys

There are 256 parents. With uniform keys, 192 have 64 children each. With skewed keys, one has 6,176 and another 191 have 32 each. Each distribution leaves 64 parents unmatched. The ordinary filter returns a count of 9,280 after null extension. The all-rejected filter returns 256.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Uniform integer | 0.346 | 2.732 | PulseDB 7.90× | 0.563 | 3.173 | 120 |
| Uniform text | 0.385 | 3.629 | PulseDB 9.43× | 0.587 | 4.281 | 120 |
| Uniform, all rejected | 0.345 | 1.440 | PulseDB 4.18× | 0.538 | 1.734 | 120 |
| Skewed integer | 0.379 | 2.833 | PulseDB 7.47× | 0.603 | 3.359 | 120 |
| Skewed text | 0.407 | 3.660 | PulseDB 9.00× | 0.582 | 4.134 | 120 |
| Skewed, all rejected | 0.382 | 1.517 | PulseDB 3.97× | 0.589 | 1.942 | 120 |

### Controls

The primary-key lookup measures a small request. Counting each right-side ID forces the seven-join control to read all seven values. Neither control contributes to the read summary.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single primary-key lookup | 0.231 | 0.254 | PulseDB 1.10× | 0.322 | 0.455 | 109 |
| Seven joins with all right IDs counted | 0.410 | 3.374 | PulseDB 8.23× | 0.575 | 3.973 | 120 |

## One update and two reads

Each round changed the flag on child 1 between 1 and 2. A guard checked its previous value. The client verified that the autocommitted UPDATE affected one row, then ran two identical SELECTs and checked both results. The half-selective APPLY returned 3,999 or 4,000. The other seven counts stayed constant.

**Why the earlier 90× gap changed.** The [earlier run](https://github.com/helmutsreinis/S2G-Service-DB/blob/fcbb3384c3225c3fb3d1c514050ce55a1acd7987/benchmarks/postgresql-joins.md#one-update-and-two-reads) compared PulseDB on the D: HDD using a full flush with PostgreSQL on C: using its Windows default. It measured 73.081 ms and 0.812 ms respectively. The new tests place all stores on the same volume and record how each server synchronizes its write-ahead log (WAL). The earlier ratio cannot isolate the effect of an engine change.

### Windows sync methods

- **Full flush** (`fsync`) is the PulseDB default. PulseDB explicitly flushes the WAL after writing a group. PostgreSQL was configured to use `fsync` in the matching control.
- **Write-through** (`open_datasync`) is an opt-in setting in the tested PulseDB development build and the default reported by PostgreSQL on this Windows host. It requests synchronous write-through when opening the WAL. PostgreSQL kept `fsync=on` and `synchronous_commit=on` in every edit session.

**Power-loss protection depends on the device and controller.** With write-through, volatile hardware caches may still hold acknowledged writes. These latency tests cannot establish equivalent protection during a power failure. See [Windows caching behavior](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew#caching-behavior) and [PostgreSQL WAL reliability](https://www.postgresql.org/docs/16/wal-reliability.html).

### C: results

The table shows geometric means of the eight case medians and p95s in milliseconds. Each case had 120 measured rounds per mode. For combined phases we summed request times within each round before calculating percentiles.

| Mode and phase | PulseDB p50 | PG p50 | Faster at p50 | PulseDB p95 | PG p95 | PulseDB p50 wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full flush · Committed UPDATE | 3.076 | 3.101 | PulseDB 1.01× | 3.496 | 3.541 | 8/8 |
| Full flush · First SELECT | 0.565 | 3.294 | PulseDB 5.83× | 0.827 | 4.025 | 8/8 |
| Full flush · Repeat SELECT | 0.308 | 3.037 | PulseDB 9.86× | 0.562 | 3.829 | 8/8 |
| Full flush · Both SELECTs | 0.898 | 6.392 | PulseDB 7.12× | 1.383 | 7.590 | 8/8 |
| Full flush · UPDATE + first SELECT | 3.751 | 6.735 | PulseDB 1.80× | 4.406 | 7.631 | 8/8 |
| Full flush · UPDATE + both SELECTs | 4.081 | 9.934 | PulseDB 2.43× | 4.860 | 11.252 | 8/8 |
| Write-through · Committed UPDATE | 0.615 | 0.549 | PG 1.12× | 0.927 | 0.811 | 0/8 |
| Write-through · First SELECT | 0.552 | 3.183 | PulseDB 5.77× | 0.814 | 3.885 | 8/8 |
| Write-through · Repeat SELECT | 0.307 | 3.042 | PulseDB 9.91× | 0.549 | 3.831 | 8/8 |
| Write-through · Both SELECTs | 0.879 | 6.285 | PulseDB 7.15× | 1.346 | 7.462 | 8/8 |
| Write-through · UPDATE + first SELECT | 1.212 | 3.832 | PulseDB 3.16× | 1.741 | 4.711 | 8/8 |
| Write-through · UPDATE + both SELECTs | 1.548 | 6.936 | PulseDB 4.48× | 2.229 | 8.242 | 8/8 |

On C: the engines differed by 0.025 ms on the full-flush UPDATE. PostgreSQL led the write-through UPDATE by 0.066 ms. Both SELECTs favored PulseDB. The complete sequence took 4.081 ms against 9.934 ms with full flushes and 1.548 ms against 6.936 ms with write-through.

### HDD results

All three stores used the same D: hard disk. These 24-round tests had separate stores and timings from the C: tests. Full-flush UPDATE medians ranged from 102.5 to 160.1 ms for PulseDB and 112.7 to 166.4 ms for PostgreSQL. The geometric means below give each case equal weight. The first case was particularly variable. Pooling all 192 individual full-flush UPDATEs instead gives medians of 153.698 ms and 159.007 ms, respectively.

| Mode and phase | PulseDB p50 | PG p50 | Faster at p50 | PulseDB p95 | PG p95 | PulseDB p50 wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full flush · Committed UPDATE | 144.451 | 152.192 | PulseDB 1.05× | 278.261 | 267.631 | 8/8 |
| Full flush · UPDATE + both SELECTs | 145.963 | 161.146 | PulseDB 1.10× | 279.978 | 278.253 | 8/8 |
| Write-through · Committed UPDATE | 0.891 | 0.731 | PG 1.22× | 2.541 | 1.692 | 0/8 |
| Write-through · UPDATE + both SELECTs | 1.898 | 7.281 | PulseDB 3.84× | 4.348 | 9.366 | 8/8 |

Do not compare the two HDD sessions as a general speedup. Disk traffic, caching and the synchronization method all affect when the server can reply. There was no 120-round HDD run.

### Committed UPDATE

The following per-case tables use C: and 120 rounds. Wins count individual rounds. The CSV also contains each SELECT, the sum of both reads, the UPDATE plus the first read, and the 24-round HDD timings.

#### Full flush

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 3.168 | 3.228 | PulseDB 1.02× | 3.609 | 3.664 | 70 |
| APPLY, all rejected | 3.091 | 3.109 | PulseDB 1.01× | 3.402 | 3.408 | 61 |
| Uniform integer | 3.257 | 3.260 | PulseDB 1.00× | 3.673 | 3.821 | 56 |
| Uniform text | 2.951 | 2.979 | PulseDB 1.01× | 3.386 | 3.245 | 62 |
| Uniform, all rejected | 2.960 | 3.008 | PulseDB 1.02× | 3.364 | 3.548 | 69 |
| Skewed integer | 3.034 | 3.041 | PulseDB 1.00× | 3.432 | 3.699 | 63 |
| Skewed text | 3.098 | 3.108 | PulseDB 1.00× | 3.553 | 3.423 | 63 |
| Skewed, all rejected | 3.060 | 3.085 | PulseDB 1.01× | 3.566 | 3.557 | 72 |

#### Write-through

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 0.736 | 0.630 | PG 1.17× | 1.109 | 0.899 | 35 |
| APPLY, all rejected | 0.682 | 0.621 | PG 1.10× | 1.029 | 0.940 | 40 |
| Uniform integer | 0.598 | 0.529 | PG 1.13× | 0.860 | 0.821 | 42 |
| Uniform text | 0.582 | 0.544 | PG 1.07× | 0.901 | 0.736 | 43 |
| Uniform, all rejected | 0.555 | 0.494 | PG 1.12× | 0.743 | 0.701 | 45 |
| Skewed integer | 0.594 | 0.527 | PG 1.13× | 0.979 | 0.820 | 42 |
| Skewed text | 0.586 | 0.514 | PG 1.14× | 0.921 | 0.742 | 33 |
| Skewed, all rejected | 0.604 | 0.548 | PG 1.10× | 0.920 | 0.864 | 35 |

### First SELECT

#### Full flush

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 1.959 | 13.068 | PulseDB 6.67× | 2.727 | 14.074 | 120 |
| APPLY, all rejected | 1.144 | 3.369 | PulseDB 2.95× | 1.637 | 4.224 | 120 |
| Uniform integer | 0.414 | 2.931 | PulseDB 7.07× | 0.549 | 3.475 | 120 |
| Uniform text | 0.430 | 3.748 | PulseDB 8.72× | 0.660 | 4.570 | 120 |
| Uniform, all rejected | 0.394 | 1.608 | PulseDB 4.08× | 0.603 | 2.050 | 120 |
| Skewed integer | 0.394 | 2.913 | PulseDB 7.40× | 0.571 | 3.606 | 120 |
| Skewed text | 0.424 | 3.815 | PulseDB 8.99× | 0.696 | 4.736 | 120 |
| Skewed, all rejected | 0.395 | 1.604 | PulseDB 4.06× | 0.567 | 2.086 | 120 |

#### Write-through

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 1.953 | 12.938 | PulseDB 6.63× | 2.621 | 13.783 | 120 |
| APPLY, all rejected | 1.200 | 3.315 | PulseDB 2.76× | 1.745 | 4.480 | 120 |
| Uniform integer | 0.386 | 2.835 | PulseDB 7.34× | 0.589 | 3.471 | 120 |
| Uniform text | 0.412 | 3.695 | PulseDB 8.98× | 0.664 | 4.308 | 120 |
| Uniform, all rejected | 0.368 | 1.484 | PulseDB 4.03× | 0.482 | 1.866 | 120 |
| Skewed integer | 0.380 | 2.821 | PulseDB 7.42× | 0.603 | 3.210 | 120 |
| Skewed text | 0.396 | 3.656 | PulseDB 9.24× | 0.564 | 4.328 | 120 |
| Skewed, all rejected | 0.415 | 1.532 | PulseDB 3.69× | 0.657 | 2.168 | 120 |

### Immediate repeat

#### Full flush

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 0.408 | 13.014 | PulseDB 31.86× | 0.714 | 14.053 | 120 |
| APPLY, all rejected | 0.366 | 3.256 | PulseDB 8.91× | 0.580 | 3.891 | 120 |
| Uniform integer | 0.292 | 2.678 | PulseDB 9.18× | 0.532 | 3.286 | 120 |
| Uniform text | 0.296 | 3.593 | PulseDB 12.12× | 0.627 | 4.506 | 120 |
| Uniform, all rejected | 0.276 | 1.328 | PulseDB 4.81× | 0.508 | 1.985 | 120 |
| Skewed integer | 0.276 | 2.766 | PulseDB 10.01× | 0.483 | 3.236 | 120 |
| Skewed text | 0.291 | 3.610 | PulseDB 12.41× | 0.601 | 4.469 | 120 |
| Skewed, all rejected | 0.282 | 1.340 | PulseDB 4.75× | 0.487 | 1.988 | 120 |

#### Write-through

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 0.416 | 13.101 | PulseDB 31.52× | 0.638 | 14.769 | 120 |
| APPLY, all rejected | 0.432 | 3.291 | PulseDB 7.63× | 0.727 | 4.215 | 120 |
| Uniform integer | 0.283 | 2.738 | PulseDB 9.66× | 0.565 | 3.404 | 120 |
| Uniform text | 0.284 | 3.556 | PulseDB 12.52× | 0.487 | 4.151 | 120 |
| Uniform, all rejected | 0.262 | 1.297 | PulseDB 4.95× | 0.522 | 1.841 | 120 |
| Skewed integer | 0.266 | 2.681 | PulseDB 10.07× | 0.469 | 3.190 | 120 |
| Skewed text | 0.267 | 3.603 | PulseDB 13.51× | 0.489 | 4.195 | 120 |
| Skewed, all rejected | 0.295 | 1.395 | PulseDB 4.73× | 0.539 | 2.143 | 120 |

### UPDATE and both SELECTs

#### Full flush

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 5.707 | 29.228 | PulseDB 5.12× | 6.686 | 31.488 | 120 |
| APPLY, all rejected | 4.625 | 9.824 | PulseDB 2.12× | 5.412 | 11.119 | 120 |
| Uniform integer | 3.985 | 8.985 | PulseDB 2.25× | 4.650 | 10.409 | 120 |
| Uniform text | 3.693 | 10.481 | PulseDB 2.84× | 4.681 | 11.380 | 120 |
| Uniform, all rejected | 3.655 | 5.968 | PulseDB 1.63× | 4.402 | 7.284 | 120 |
| Skewed integer | 3.725 | 8.859 | PulseDB 2.38× | 4.314 | 9.874 | 120 |
| Skewed text | 3.860 | 10.681 | PulseDB 2.77× | 4.643 | 11.878 | 120 |
| Skewed, all rejected | 3.765 | 6.210 | PulseDB 1.65× | 4.485 | 7.254 | 120 |

#### Write-through

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 3,999–4,000 qualify | 3.163 | 26.756 | PulseDB 8.46× | 4.232 | 29.071 | 120 |
| APPLY, all rejected | 2.374 | 7.365 | PulseDB 3.10× | 3.249 | 9.021 | 120 |
| Uniform integer | 1.281 | 6.168 | PulseDB 4.82× | 1.864 | 7.366 | 120 |
| Uniform text | 1.304 | 7.852 | PulseDB 6.02× | 1.941 | 8.881 | 120 |
| Uniform, all rejected | 1.205 | 3.322 | PulseDB 2.76× | 1.651 | 4.030 | 120 |
| Skewed integer | 1.257 | 6.053 | PulseDB 4.82× | 1.965 | 7.079 | 120 |
| Skewed text | 1.279 | 7.847 | PulseDB 6.14× | 1.887 | 8.599 | 120 |
| Skewed, all rejected | 1.361 | 3.557 | PulseDB 2.61× | 2.000 | 5.061 | 120 |

## Repeat runs

The repeat sessions used fresh stores. The 240-round recheck covered 23 standard reads and the primary-key control. The longer repeats of the scale and high-fanout cases reversed which PulseDB server launched first. The table excludes controls. None of these sessions adds weight to the primary 41-query comparison.

| Read set | PulseDB p50 wins | PulseDB p95 wins | PG / PulseDB p50 | PG / PulseDB p95 | Faster PulseDB calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Standard A, 24 rounds | 29/29 | 28/29 | 3.05× | 2.59× | 677 / 696 |
| Standard B, 24 rounds | 29/29 | 28/29 | 3.07× | 2.63× | 667 / 696 |
| Scale, 24 rounds | 6/6 | 6/6 | 5.75× | 4.92× | 138 / 144 |
| Uniform and skewed, 24 rounds | 6/6 | 6/6 | 6.68× | 5.10× | 144 / 144 |
| Scale, reversed launch, 120 rounds | 6/6 | 6/6 | 5.21× | 4.55× | 705 / 720 |
| Uniform and skewed, reversed launch, 120 rounds | 6/6 | 6/6 | 6.11× | 4.75× | 720 / 720 |
| Subset, 240 rounds | 22/23 | 22/23 | 2.47× | 2.16× | 5,101 / 5,520 |

### Selected queries from the 240-round recheck

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 240 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, outer WHERE selects one parent | 0.351 | 0.363 | PulseDB 1.03× | 0.676 | 0.726 | 169 |
| APPLY, one prefiltered parent | 0.350 | 0.347 | PG 1.01× | 0.648 | 0.691 | 148 |
| Exactly 2 MiB, filtered | 0.556 | 2.337 | PulseDB 4.20× | 0.893 | 2.803 | 240 |
| One byte over, filtered | 0.582 | 2.370 | PulseDB 4.07× | 0.997 | 3.143 | 240 |
| One byte over, plain | 0.490 | 2.074 | PulseDB 4.24× | 0.916 | 2.923 | 239 |
| One byte over, 244 parents | 0.586 | 2.317 | PulseDB 3.95× | 0.879 | 2.848 | 240 |
| One byte over, 244 parents with index | 0.547 | 0.627 | PulseDB 1.15× | 1.063 | 1.066 | 179 |

### Short write-through run on C:

This 24-round session preceded the 120-round confirmation. The longer run reversed the launch order of the PulseDB builds and mirrored the order of the three servers within each round.

| Mode and phase | PulseDB p50 | PG p50 | Faster at p50 | PulseDB p95 | PG p95 | PulseDB p50 wins |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Write-through · Committed UPDATE | 0.611 | 0.559 | PG 1.09× | 0.900 | 0.745 | 1/8 |
| Write-through · UPDATE + both SELECTs | 1.557 | 6.969 | PulseDB 4.48× | 2.130 | 7.983 | 8/8 |

## Method

- Each server had a separate disposable store with identical synthetic rows and indexes. We analyzed changed tables and checked row counts. The read sessions used C: and both PulseDB builds’ defaults. The tested development build is separate from the public Studio 0.4.0 package and the earlier EF Core benchmarks.
- The Node.js 22.15.1 client issued one statement at a time through each database’s driver over a verified loopback TLS connection per server. PostgreSQL used TLS 1.3, the pg 8.23.1 driver, 128 MB shared buffers, 4 MB work memory and JIT enabled. PostgreSQL used LATERAL in place of APPLY.
- Each session included a preceding PulseDB build as a reference. All six request orders occurred equally often. This report compares only the new PulseDB build and PostgreSQL. Timings span the driver call through decoding or commit acknowledgement. Setup, EXPLAIN, ANALYZE and validation ran outside the timer.
- Six warmups preceded each measured series. The median is the mean of the two central samples. The nearest-rank p95 uses the 114th sorted sample out of 120, the 23rd out of 24 or the 228th out of 240. Calculations precede display rounding.
- These are single-client tests on resident data. The edit test changes a value on the same row while preserving its join key. Cold starts, key changes, sustained concurrent traffic and crash durability require separate tests.

The [CSV](postgresql-joins.csv) has 393 rows across 15 sessions. For the main reads, filter to `phase=read`, `samples=120` and `session` in `standard`, `scale` or `fanout`. For updates, filter to `session=edit` and select the volume, sample count, sync method and phase. Blank settings mean the read-only benchmark did not record those fields.

In the separate 95-case correctness suite, both PulseDB builds completed 75 cases and rejected the same 20 as expected. All 11 direct SELECT checks matched.

PulseDB release-mode executable SHA-256 `5417caa0e1ac3414b2914dd720a38e955db7755ad294490ea6fdde28e530cce2`.
