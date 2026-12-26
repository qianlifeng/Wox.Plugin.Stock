# Stock US quote batches on macOS

**Decision** — Keep Yahoo Spark for groups of US symbols in Stock 1.5.6. Split requests at 20 symbols. Match responses by symbol within their own batch because Yahoo can reorder rows and silently omit symbols. Reuse the Chart metadata parser for regular and extended prices. Single lookups and missing or invalid rows use Chart, then Tencent as before. Allow Spark 2.5 s to leave room for fallback inside a 5 s widget or directed-query deadline.

## Same-machine replay

- MBP-M3Max-01, Mac15,11, Apple M3 Max, 14 cores, 36 GiB, arm64, macOS 27.3 (26C62), 3456 × 2234 Retina, battery power. Go 1.26.5. One disposable build from `55326d1a1` plus the local unified refresh changes, tags `sqlite_fts5,wox_automation,wox_ghostty`, `-X wox/util.ProdEnv=true`, version set to 2.5.5 for plugin eligibility. No profiler attached.
- Clone one local profile snapshot (`wox.core/performance/macos/prepare.py`) per run with installed Stock 1.5.5 or the locally installed release WASM for 1.5.6. Keep the normal Wox running, other plugins active and real network access. Disable telemetry and point cloud sync at loopback in the test copy. Keep Scheduled enabled, 25 US symbols, one Hong Kong symbol, one crypto asset, four homepage charts, one overlapping desktop chart and one desktop watchlist.
- Set the oldest chart snapshot to 38 s before launch. Preserve the captured 30.68 s gap to the watchlist and the 3 ms spread across charts. Use the launcher and sampler (`wox.core/performance/macos/workload.py`), hide after 2 s, start sampling at 12 s and measure 125 s. Sample the launcher physical footprint once per second. CPU is user plus system time divided by elapsed time, with 100% for one core. The tree includes the supervisor and observed descendants.
- Count Stock HTTP attempts at Core's `client.Do` in `plugin/api_http.go`, including individual batch items. Exclude internal redirects. Time each Stock `p.Refresh` in unified_refresh.go (`wox.core/plugin/unified_refresh.go`), including network waits. Track WASM init starts and successful snapshots separately. Only aggregate values are recorded here.

## Results

Each 125 s run included five Stock WASM starts and five refreshes. The desktop watchlist expired around 52 s, followed by Scheduled at 60 s and 120 s. The two chart calls started around 22 s and 83 s. This produced three quote passes and two chart passes. Six widget timestamps advanced in every run. All 27 cached rows had prices. Both final runs matched the original 25 US quotes on source, price, daily percentage, exchange time and extended session data.

A1 and A4 used 1.5.5. B2 used an intermediate 1.5.6 build with the previous 8 s HTTP timeout. B3 used the final installed 1.5.6 build with the 2.5 s Spark timeout. Quote timings show one desktop watchlist call followed by two Scheduled calls. Chart timings cover five widgets per call. Other HTTP counts cover non-Stock plugins.

| Run | PID | Input | Stock HTTP / failed | Quotes (ms) | Charts (ms) | Other HTTP | CPU main / tree | Main median / peak / end (MiB) |
| --- | ---: | --- | ---: | --- | --- | ---: | --- | --- |
| A1 | 66929 | Yes | 97 / 0 | 3288 / 668 / 767 | 588 / 527 | 5 | 0.980% / 1.019% | 73.33 / 86.45 / 72.50 |
| B2 | 68125 | Yes | 28 / 0 | 624 / 188 / 209 | 345 / 258 | 10 | 1.214% / 1.250% | 75.38 / 98.35 / 75.28 |
| B3 | 68466 | Yes | 28 / 0 | 675 / 288 / 258 | 567 / 377 | 10 | 1.603% / 1.644% | 83.75 / 109.78 / 82.16 |
| A4 | 68668 | No | 97 / 0 | 979 / 599 / 878 | 674 / 325 | 10 | 1.190% / 1.239% | 79.27 / 92.14 / 77.80 |

For the last pair, isolate seconds 72–132 after automation was ready. This window includes the second five-chart call and the second Scheduled call. Their separate timings include network waits.

| Run | Stock HTTP | Quotes (ms) | Charts (ms) | Sum (ms) | CPU main / tree | Main median / peak / end (MiB) |
| --- | ---: | ---: | ---: | ---: | --- | --- |
| A4 | 35 | 878 | 325 | 1203 | 1.015% / 1.070% | 78.80 / 92.14 / 77.72 |
| B3 | 12 | 258 | 377 | 635 | 1.040% / 1.087% | 83.77 / 94.06 / 82.16 |

The separately running local Wox debug process (PID 59270, Stock 1.5.6) averaged 1.647% CPU over 125 s with 104.66 / 113.69 / 97.38 MiB median / peak / end. All 6 widget timestamps advanced and the quote cache changed 2 times. This observational sample used the existing session without forcing window visibility. It ran alongside the replay and has no matching live baseline.

## Interpretation

- The two Scheduled calls averaged 738.5 ms in A4 and 273 ms in B3, a 63.0% reduction. Each quote pass went from 27 attempts to four. Spark covered 20 and five US symbols in two requests, with no Chart retries in either network run. Tencent and Binance still used one request each.
- In the later 60 s window, both runs used eight additional chart requests. The separate chart refresh could not reuse the three daily prices that the [earlier aligned trial](2026-12-26-macos-stock-quotes.md) shared in a single call. This explains 35 → 12 attempts per minute here versus the original 32 → 9 estimate. The two calls' summed wall time fell 47.2%. The chart call alone took 52 ms longer.
- The process measurements show no CPU or memory savings. In the later minute, B3 used 0.025 percentage points more CPU and 4.97 MiB more median footprint than A4. Across the full window, B3 peaked 17.64 MiB higher. All plugins were active, three runs detected user input and network latency varied. These runs cannot isolate the cause of the footprint difference. Keep the individual observations separate.

## Fallback and memory checks

Use the Wox WASM host to replay saved public Yahoo responses for 25 US symbols, including a ticker with a share class. Both versions produced byte-identical serialized watchlist snapshots. A successful refresh used 25 Chart calls in 1.5.5 and two Spark calls in 1.5.6. Returning HTTP 503 on the second Spark batch raised the new count to seven, with only those five symbols recovered individually. Rust tests also cover unordered responses, a missing symbol, an invalid price, a mismatched symbol, malformed JSON, timeout and Tencent fallback.

Decoding the entire 20-symbol JSON tree together grew the guest from 1,344 KiB at initialization to 1,472 KiB. Borrowing the raw rows and decoding one row at a time brought the peak back to 1,408 KiB, matching 1.5.5 in this replay, including the failed-batch case. These are logical WASM pages. Process footprint also includes native code, allocator state, rendering and other plugins. The packaged archive grew by about 9 KiB.

**Next check** — Validate live updates across the start and end of extended trading. During this closed-market sample the fields matched, and simulated premarket prices exercised the session logic. A degraded Spark service can cost an extra batch attempt before the Chart requests. Monitor how often this happens before changing the timeout.
