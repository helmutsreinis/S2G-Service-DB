# PulseDB vs PostgreSQL on join workloads

2 January 2027 · Windows x64 · AMD Ryzen 5 3600 · PostgreSQL 16.16 · PulseDB development build

**Reads favored PulseDB. Updates favored PostgreSQL.** PulseDB had the lower median on 39 of 41 read workloads and the lower p95 on all 41. When a request included a committed update followed by two reads, PostgreSQL finished faster in every one of the eight cases.

The [timings and SQL](postgresql-joins.csv) include all test sessions. [Read details](#read-latency-by-query) · [Updates and reads](#one-update-and-two-reads) · [Repeat runs](#repeat-runs) · [Method](#method)

## Read results

Each query ran for 120 measured rounds after six warmups. The standard and larger sets contain different queries. The combined row weights every query equally. The controls and separately timed updates are excluded.

| Read set | PulseDB p50 wins | PulseDB p95 wins | PG / PulseDB p50 | PG / PulseDB p95 | Faster PulseDB calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Standard | 27/29 | 29/29 | 2.98× | 2.59× | 3,209 / 3,480 |
| Larger inputs | 12/12 | 12/12 | 5.85× | 4.67× | 1,427 / 1,440 |
| All reads | 39/41 | 41/41 | 3.63× | 3.08× | 4,636 / 4,920 |
| Excluding the million-pair count | 38/40 | 40/40 | 3.32× | 2.81× | 4,516 / 4,800 |

The PG / PulseDB columns show geometric means of the per-query latency ratios. Values above 1 favor PulseDB. The final column counts individual paired rounds with lower latency on PulseDB. Each pair compares the same query in the same round.

**The largest outlier** was a pure COUNT over a million cross-joined pairs. PulseDB can multiply two input counts and still charge the full logical work. It took 0.405 ms against 55.866 ms on PostgreSQL. The query returned a single number. Its 138.08× ratio does not describe the cost of returning a million rows.

**PostgreSQL’s two median wins** both involved a single selected parent. It led by 18.2 microseconds with an outer WHERE and 33.8 microseconds with a prefiltered input. The ordering reversed in the 240-round recheck. For these short requests, the client and connection overhead are part of the measurement.

## Read latency by query

Times are milliseconds. The p50 is the median. The p95 is the time by which 95% of requests finished. Lower values are better. The comparison column names the faster engine and divides the slower median by the faster one. PG means PostgreSQL. Calculations use unrounded samples.

### Indexed lookups and APPLY

These seven queries use up to 1,000 parents. PostgreSQL uses LATERAL for the corresponding APPLY operations.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Indexed join, 1,000 hits | 0.481 | 0.736 | PulseDB 1.53× | 0.737 | 1.053 | 114 |
| APPLY, 999 hits | 0.396 | 1.852 | PulseDB 4.68× | 0.563 | 2.392 | 120 |
| APPLY, 1,000 hits | 0.377 | 1.840 | PulseDB 4.89× | 0.558 | 2.351 | 120 |
| APPLY, 1,000 filtered out | 0.354 | 0.667 | PulseDB 1.88× | 0.487 | 0.988 | 119 |
| APPLY, outer WHERE selects one parent | 0.332 | 0.314 | PG 1.06× | 0.428 | 0.573 | 51 |
| APPLY, one prefiltered parent | 0.364 | 0.330 | PG 1.10× | 0.524 | 0.627 | 42 |
| Filtered indexed join, 1 of 1,000 | 0.277 | 0.303 | PulseDB 1.09× | 0.519 | 0.529 | 89 |

### Integer joins around 8,192 children

The inputs straddle an 8,192-row planning threshold. The last two queries have a secondary index.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Filtered hash, 123 × 8,192 | 0.359 | 1.260 | PulseDB 3.51× | 0.670 | 1.516 | 119 |
| Plain equality, 123 × 8,193 | 0.343 | 1.024 | PulseDB 2.98× | 0.604 | 1.335 | 120 |
| Filtered hash, 122 × 8,193 | 0.407 | 1.272 | PulseDB 3.13× | 0.604 | 1.608 | 120 |
| Filtered hash, 123 × 8,193 | 0.385 | 1.284 | PulseDB 3.34× | 0.627 | 1.677 | 120 |
| Filtered join, 1 of 123 parents | 0.258 | 0.843 | PulseDB 3.27× | 0.465 | 1.148 | 120 |
| One prefiltered parent × 8,193 | 0.342 | 0.929 | PulseDB 2.72× | 0.629 | 1.436 | 120 |
| Indexed join, 123 × 8,193 | 0.314 | 0.370 | PulseDB 1.18× | 0.671 | 0.686 | 101 |
| Filtered indexed join, 1 of 123 | 0.231 | 0.288 | PulseDB 1.25× | 0.421 | 0.456 | 112 |

### Wide text keys around 2 MiB

The fixture starts with 245 parents and 4,096 children. Extending one 378-byte key by a byte takes the estimated input beyond 2 MiB. The final two queries remove one parent. Only the last query uses a secondary index.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Exactly 2 MiB, filtered | 0.608 | 2.354 | PulseDB 3.87× | 1.293 | 3.348 | 120 |
| One byte over, filtered | 0.645 | 2.492 | PulseDB 3.86× | 1.218 | 3.232 | 120 |
| One byte over, plain | 0.502 | 2.113 | PulseDB 4.21× | 0.772 | 2.744 | 120 |
| One byte over, 244 parents | 0.467 | 1.991 | PulseDB 4.26× | 0.731 | 2.631 | 120 |
| One byte over, 244 parents with index | 0.467 | 0.571 | PulseDB 1.22× | 0.931 | 1.012 | 102 |

### Counts and highest IDs

The correlated and grouped queries return ordered results per parent. The count fixture contains 10,000 child rows.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY count, 99 parents | 0.859 | 2.867 | PulseDB 3.34× | 1.105 | 4.001 | 120 |
| APPLY count, 200 parents | 1.143 | 5.007 | PulseDB 4.38× | 1.476 | 5.966 | 120 |
| Grouped COUNT, 200 parents | 0.967 | 3.944 | PulseDB 4.08× | 1.579 | 5.076 | 120 |
| Highest ID, 200 parents | 2.818 | 16.448 | PulseDB 5.84× | 3.598 | 17.226 | 120 |
| Highest ID, 99 parents | 2.214 | 14.552 | PulseDB 6.57× | 3.171 | 15.750 | 120 |
| Grouped MAX, 200 parents | 1.009 | 3.800 | PulseDB 3.76× | 1.510 | 4.306 | 120 |

### Cross joins

Both queries return one count. The second filters the first input to a single parent.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Cross join, 1 million pairs | 0.405 | 55.866 | PulseDB 138.08× | 0.541 | 61.858 | 120 |
| Cross join, 1 of 1,001 parents | 0.261 | 0.376 | PulseDB 1.44× | 0.421 | 0.554 | 112 |

### Seven joins on 46 parents

Each of seven LEFT JOINs looks up a child using the same parent ID. The query counts the output rows.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Seven unique-key joins, 46 parents | 0.468 | 0.536 | PulseDB 1.15× | 0.706 | 0.811 | 88 |

## Larger inputs

### APPLY on 10,000 parents

Of 10,000 parents, 8,000 have a matching child. The three filters keep all, half or none of those hits.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 8,000 qualify | 0.492 | 13.382 | PulseDB 27.21× | 0.712 | 14.215 | 120 |
| APPLY, 4,000 qualify | 0.507 | 12.870 | PulseDB 25.39× | 0.676 | 13.463 | 120 |
| APPLY, all rejected | 0.457 | 3.324 | PulseDB 7.28× | 0.645 | 3.667 | 120 |

### Duplicate keys on 1,000 parents

Of 1,000 parents, 800 have three children each. Two children per matching parent pass the filter. With 200 unmatched parents the LEFT JOIN count is 1,800.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Duplicate integer keys | 0.490 | 1.075 | PulseDB 2.19× | 0.837 | 1.547 | 120 |
| Duplicate text keys | 0.891 | 2.156 | PulseDB 2.42× | 1.284 | 2.840 | 120 |

### Seven linked joins on 10,000 parents

Each join uses the previous child’s next ID. The query counts 10,000 parents and 7,994 matches at the seventh child.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Seven linked joins | 18.955 | 21.136 | PulseDB 1.12× | 23.208 | 25.758 | 107 |

### 12,288 children with uniform or skewed keys

There are 256 parents. With uniform keys, 192 have 64 children each. With skewed keys, one has 6,176 and another 191 have 32 each. Each distribution leaves 64 parents unmatched. The ordinary filter returns a count of 9,280 after null extension. The all-rejected filter returns 256.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Uniform integer | 0.400 | 2.870 | PulseDB 7.18× | 0.636 | 3.303 | 120 |
| Uniform text | 0.444 | 3.740 | PulseDB 8.42× | 0.685 | 4.183 | 120 |
| Uniform, all rejected | 0.365 | 1.434 | PulseDB 3.93× | 0.563 | 1.916 | 120 |
| Skewed integer | 0.394 | 2.883 | PulseDB 7.32× | 0.690 | 3.327 | 120 |
| Skewed text | 0.488 | 3.786 | PulseDB 7.76× | 0.722 | 4.427 | 120 |
| Skewed, all rejected | 0.373 | 1.499 | PulseDB 4.02× | 0.574 | 1.905 | 120 |

### Controls

The primary-key lookup measures a small request. Counting each right-side ID forces the seven-join control to read all seven values. Neither control contributes to the read summary.

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 120 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Single primary-key lookup | 0.282 | 0.287 | PulseDB 1.02× | 0.400 | 0.493 | 77 |
| Seven joins with all right IDs counted | 0.528 | 4.304 | PulseDB 8.15× | 0.723 | 5.148 | 120 |

## One update and two reads

Each round changed the flag on child 1 between 1 and 2, checked that the autocommitted UPDATE affected one row, then ran two identical SELECTs. We checked both results. The half-selective APPLY returned 3,999 or 4,000. The other seven counts stayed constant. We timed 24 rounds per case after six warmups.

**PostgreSQL was 9.76× faster for the full cycle** by the geometric mean of the eight median ratios. PulseDB had the faster first read in all 192 pairs, but PostgreSQL had the faster update in all 192. For the six joins with 12,288 children, PulseDB took 0.490–0.630 ms on the first read after the edit.

| Phase | PulseDB p50¹ | PG p50¹ | Faster engine | PulseDB p50 wins | PulseDB p95 wins |
| --- | ---: | ---: | ---: | ---: | ---: |
| Committed UPDATE | 73.081 | 0.812 | PG 89.98× | 0/8 | 0/8 |
| First SELECT | 0.696 | 3.326 | PulseDB 4.78× | 8/8 | 8/8 |
| Immediate repeat | 0.344 | 3.093 | PulseDB 8.98× | 8/8 | 8/8 |
| Both SELECTs | 1.064 | 6.533 | PulseDB 6.14× | 8/8 | 8/8 |
| UPDATE and first SELECT | 74.388 | 4.380 | PG 16.98× | 0/8 | 0/8 |
| UPDATE and both SELECTs | 75.106 | 7.698 | PG 9.76× | 0/8 | 0/8 |

¹ Each summary time is the geometric mean of the eight workload medians in milliseconds. Combined phases add the measured durations within each round before taking percentiles. The UPDATE timing includes processing and acknowledgement. These measurements do not identify how much time either engine spent on disk synchronization.

### Committed UPDATE

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 24 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 4,000 qualify | 153.729 | 0.818 | PG 188.04× | 172.551 | 2.213 | 0 |
| APPLY, all rejected | 157.936 | 0.763 | PG 207.10× | 168.084 | 2.146 | 0 |
| Uniform integer | 156.244 | 0.776 | PG 201.33× | 165.955 | 2.118 | 0 |
| Uniform text | 141.388 | 1.015 | PG 139.36× | 161.486 | 2.201 | 0 |
| Uniform, all rejected | 153.955 | 0.797 | PG 193.12× | 161.254 | 2.138 | 0 |
| Skewed integer | 22.244 | 0.765 | PG 29.10× | 26.317 | 1.078 | 0 |
| Skewed text | 22.913 | 0.836 | PG 27.40× | 25.764 | 1.148 | 0 |
| Skewed, all rejected | 19.331 | 0.757 | PG 25.55× | 22.072 | 0.985 | 0 |

### First SELECT

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 24 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 4,000 qualify | 2.156 | 12.880 | PulseDB 5.97× | 2.827 | 16.914 | 24 |
| APPLY, all rejected | 1.205 | 3.254 | PulseDB 2.70× | 1.525 | 3.913 | 24 |
| Uniform integer | 0.490 | 2.849 | PulseDB 5.82× | 0.536 | 3.083 | 24 |
| Uniform text | 0.538 | 3.862 | PulseDB 7.18× | 0.771 | 4.728 | 24 |
| Uniform, all rejected | 0.508 | 1.539 | PulseDB 3.03× | 0.728 | 2.045 | 24 |
| Skewed integer | 0.506 | 2.956 | PulseDB 5.84× | 0.768 | 3.269 | 24 |
| Skewed text | 0.630 | 4.169 | PulseDB 6.61× | 0.941 | 5.199 | 24 |
| Skewed, all rejected | 0.498 | 1.713 | PulseDB 3.44× | 0.719 | 2.194 | 24 |

### Immediate repeat

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 24 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 4,000 qualify | 0.429 | 12.971 | PulseDB 30.21× | 1.173 | 16.229 | 24 |
| APPLY, all rejected | 0.383 | 3.288 | PulseDB 8.57× | 0.785 | 3.990 | 24 |
| Uniform integer | 0.299 | 2.634 | PulseDB 8.82× | 0.611 | 3.273 | 24 |
| Uniform text | 0.317 | 3.854 | PulseDB 12.16× | 0.556 | 4.947 | 24 |
| Uniform, all rejected | 0.310 | 1.270 | PulseDB 4.10× | 0.536 | 2.157 | 24 |
| Skewed integer | 0.297 | 2.751 | PulseDB 9.25× | 0.680 | 4.181 | 24 |
| Skewed text | 0.444 | 4.102 | PulseDB 9.23× | 0.910 | 5.050 | 24 |
| Skewed, all rejected | 0.311 | 1.351 | PulseDB 4.34× | 0.663 | 2.119 | 24 |

### UPDATE and both SELECTs

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 24 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, 4,000 qualify | 156.511 | 26.595 | PG 5.88× | 175.656 | 35.307 | 0 |
| APPLY, all rejected | 159.708 | 7.630 | PG 20.93× | 169.642 | 9.366 | 0 |
| Uniform integer | 157.218 | 6.450 | PG 24.38× | 166.734 | 7.797 | 0 |
| Uniform text | 142.328 | 9.296 | PG 15.31× | 162.682 | 10.682 | 0 |
| Uniform, all rejected | 154.729 | 4.075 | PG 37.97× | 162.087 | 5.334 | 0 |
| Skewed integer | 23.760 | 6.518 | PG 3.65× | 27.528 | 8.334 | 0 |
| Skewed text | 24.172 | 9.459 | PG 2.56× | 26.729 | 10.558 | 0 |
| Skewed, all rejected | 20.370 | 4.032 | PG 5.05× | 23.479 | 4.946 | 0 |

## Repeat runs

The two 24-round standard runs and the 240-round recheck used fresh stores. The recheck repeated 23 standard queries, including the two wide-text joins, and reversed the PulseDB launch order. These sessions are separate checks and add no extra weight to the 41-query summary.

| Read set | PulseDB p50 wins | PulseDB p95 wins | PG / PulseDB p50 | PG / PulseDB p95 | Faster PulseDB calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| Standard A, 24 rounds | 29/29 | 27/29 | 3.01× | 2.63× | 673 / 696 |
| Standard B, 24 rounds | 28/29 | 26/29 | 3.03× | 2.59× | 675 / 696 |
| Scale, 24 rounds | 6/6 | 6/6 | 5.28× | 4.36× | 140 / 144 |
| Uniform and skewed, 24 rounds | 6/6 | 6/6 | 6.35× | 4.96× | 144 / 144 |
| Subset, 240 rounds | 23/23 | 22/23 | 2.59× | 2.32× | 5,246 / 5,520 |

### Selected queries from the 240-round recheck

| Workload | PulseDB p50 | PG p50 | Faster engine | PulseDB p95 | PG p95 | PulseDB wins / 240 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| APPLY, outer WHERE selects one parent | 0.266 | 0.279 | PulseDB 1.05× | 0.404 | 0.432 | 198 |
| APPLY, one prefiltered parent | 0.277 | 0.282 | PulseDB 1.02× | 0.424 | 0.486 | 178 |
| Exactly 2 MiB, filtered | 0.414 | 1.667 | PulseDB 4.03× | 0.701 | 2.450 | 240 |
| One byte over, filtered | 0.420 | 1.755 | PulseDB 4.18× | 0.789 | 2.564 | 240 |
| One byte over, plain | 0.371 | 1.486 | PulseDB 4.00× | 0.645 | 2.327 | 240 |
| One byte over, 244 parents | 0.409 | 1.645 | PulseDB 4.02× | 0.711 | 2.494 | 240 |
| One byte over, 244 parents with index | 0.405 | 0.520 | PulseDB 1.28× | 0.782 | 0.793 | 206 |

## Method

- Each engine used a separate disposable store with identical synthetic rows and indexes. Changed tables were analyzed and row counts checked. The comparison used an unreleased development build. The Studio release and earlier EF Core measurements are separate.
- The Node.js 22.15.1 client issued one statement at a time through the native drivers using one verified loopback TLS connection per server. PostgreSQL used TLS 1.3, the pg 8.23.1 driver, 128 MB shared buffers, 4 MB work memory and JIT enabled.
- Each session also ran the preceding PulseDB build as a reference. All six request orders occurred equally often. This comparison uses only the newer PulseDB build and PostgreSQL. Timings span the driver call through decoding. Setup, EXPLAIN, ANALYZE and result validation were outside the timer.
- The median averages the two central samples. The nearest-rank p95 uses the 114th sorted sample out of 120, the 23rd out of 24 or the 228th out of 240. Small differences can change direction between sessions.
- These are single-client tests on resident data. The edit test changes a value on the same row while preserving its join key. Cold starts, key changes, sustained concurrent traffic and crash durability require separate tests.

The [CSV](postgresql-joins.csv) contains the SQL, round counts, p50, p95 and paired wins for each query and phase. The 95-case correctness suite is separate. Both PulseDB builds completed 75 cases and rejected the same 20 as expected.

PulseDB release-mode executable SHA-256 `d593dc06883b198ee247097149c4ad993190c4d53a78897bc00605945488064e`.
