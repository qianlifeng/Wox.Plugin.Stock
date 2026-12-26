# Stock watchlist HTTP failures on macOS

The [Spark follow-up](2026-12-26-macos-stock-spark.md) measures Stock 1.5.5 and 1.5.6 with Scheduled enabled and a different interval between chart and watchlist refreshes.

**Decision** — Keep [unified refresh](2026-12-26-macos-unified-refresh.md). Stock 1.5.4 changes quote priority, shares current US quotes with matching chart headers and releases full watchlist rows before chart requests. The earlier run counted failed attempts without identifying where they occurred. This series adds provider and response counters.

## What generated the requests

Stock 1.5.3 tried Eastmoney separately for 24 US listings with provider IDs and one Hong Kong listing. Each of these 25 requests per cycle returned HTTP 502. Wox received HTTP responses, so these failures occurred before quote parsing. The counters cannot establish which upstream service or intermediary produced the 502s. The plugin then obtained the US quotes from Yahoo and the Hong Kong quote from Tencent. The remaining US listing already used Yahoo directly. A successful Eastmoney US quote would also have caused a Yahoo lookup for extended hours.

In 1.5.4, Yahoo supplies US regular and extended prices together. Missing symbols go to Tencent in one batch and then to Eastmoney individually. Hong Kong quotes start with Tencent. The order for mainland China and crypto is unchanged. Only a current, matching Yahoo watchlist quote with daily percentage data can replace a longer chart's separate daily lookup. A one-day plot still fetches its time series. Cached quotes never qualify for this reuse.

## Same-machine replay

- MBP-M3Max-01, Mac15,11, Apple M3 Max, 14 cores, 36 GiB, arm64, macOS 27.3 (26C62), 3456 × 2234 Retina, battery at all checkpoints, Go 1.26.5. One disposable build for all trials, based on `55326d1a1` plus local unified refresh, tags `sqlite_fts5,wox_automation,wox_ghostty`, `-X wox/util.ProdEnv=true`. The test build reports 2.5.5 for plugin eligibility.
- Clone one profile snapshot (`wox.core/performance/macos/prepare.py`) per run. A uses installed Stock 1.5.3. B and C use the same profile with Stock 1.5.4 installed through Wox. Keep the user's Wox running separately, normal networking and the other plugins active. Telemetry is disabled and cloud sync points at loopback. Scheduled and background process grants remain off for Stock.
- Four background homepage charts, one overlapping desktop chart, one desktop watchlist with 27 entries, 60 s intervals. Set the oldest Stock snapshot to 27 s before start, maintaining the original 5 ms spread. Warm up hidden for 12 s and observe 135 s per process in A, B, B, A order. B was an intermediate build of 1.5.4. C is the final package, replayed twice afterward on this same machine and snapshot.
- In the test build, count each Stock `client.Do` in `plugin/api_http.go`, including individual batch items. Classify by provider, query type, HTTP status or transport error. Exclude internal redirects and downloads outside this API. Time the Stock WASM guest call including network waits. Count init starts separately. Only aggregate counters enter the report.
- Use `proc_pid_rusage` on the launcher PID. Report user plus system CPU divided by elapsed time (100% = one core) and physical footprint sampled at 1 Hz. User input is a boolean. The process includes work by other plugins.

## Evidence

| Run | Input | HTTP / 502 | Yahoo quotes / chart requests | Tencent / Binance | Stock calls / starts | Guest time, total ms | CPU | Main MiB median / sampled peak / end |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 | Yes | 120 / 50 | 50 / 16 | 2 / 2 | 2 / 2 | 4252 | 1.594% | 77.25 / 85.11 / 79.92 |
| B2 | Yes | 64 / 0 | 50 / 10 | 2 / 2 | 2 / 2 | 3102 | 1.464% | 83.78 / 96.35 / 84.30 |
| B3 | Yes | 64 / 0 | 50 / 10 | 2 / 2 | 2 / 2 | 3119 | 1.32% | 79.74 / 103.02 / 79.95 |
| A4 | No | 120 / 50 | 50 / 16 | 2 / 2 | 2 / 2 | 4308 | 1.202% | 82.33 / 89.60 / 82.19 |
| C5 | Yes | 64 / 0 | 50 / 10 | 2 / 2 | 2 / 2 | 2918 | 1.95% | 83.83 / 98.13 / 82.47 |
| C6 | Yes | 64 / 0 | 50 / 10 | 2 / 2 | 2 / 2 | 2931 | 1.6% | 82.25 / 100.83 / 80.42 |

Each window contained two Stock refreshes. A made 60 requests per cycle, including 25 HTTP 502s. C made 32, all HTTP 200, saving 46.7%. The final breakdown was 25 Yahoo quotes, five chart requests, one Tencent request and one Binance request. Reusing three daily prices removed three chart lookups. The 27 rows received prices on every pass, and all six Stock snapshots advanced in every window. C6 logged one generic widget refresh failure across all plugins. Its source could not be determined from the counters. All 64 Stock responses in C6 returned HTTP 200.

Guest wall time per refresh was 2.126–2.154 s in A and 1.459–1.466 s in C, including network waits. No process-level CPU or memory improvement was demonstrated. Both C windows had higher sampled memory peaks and CPU than the A windows. Median memory varied in both directions. Five of six windows detected input. HTTP attempts from other plugins varied from 4 and 7 in A to 9 and 20 in C. These runs cannot isolate the plugin's contribution to the process totals.

## Controlling for data and guest memory

The first ten seconds, before Stock refreshed, already differed across launches. The main process median over those ten seconds was 79.78 MiB in A1 and 87.19 MiB in B2. Over the full 135 s, the launcher also made 4 and 16 HTTP requests from other plugins respectively. Keep individual results for the mixed-use observations. The later C trials are separate checks of the installed package.

An additional offline replay used the release WASM binaries through the Go host with a synthetic watchlist of the same size and market mix. Return 502 for every Eastmoney attempt and identical successful prices from the other providers. Supply 252 points per annual series, 78 per intraday series and six widget requests with three overlapping US symbols. Compare serialized widget snapshots and the guest's linear memory after initialization and refresh. Across ten repetitions of A, B, C, C, B, A (20 calls per variant), all six snapshots matched exactly. All guests started at 1,344 KiB.

| Guest | Requests / 502 | Peak 1,408 KiB | Peak 1,472 KiB |
| --- | ---: | ---: | ---: |
| A · Stock 1.5.3 | 60 / 25 | 20 | 0 |
| B · Full quotes held through chart parsing | 32 / 0 | 8 | 12 |
| C · Only symbol, price and daily change retained for charts | 32 / 0 | 20 | 0 |

The offline counters measure WASM linear memory in 64 KiB pages. Process footprint includes native allocations, caches and other plugins. The extra page in B cannot explain multiple MiB of process variation. The final local package matched the guest tested as C.

**Tradeoffs** — Users for whom Eastmoney succeeds may now see a different source or exchange timestamp. If Yahoo is unavailable, fallback prices can lack extended session data. The plugin skips repeat Yahoo lookups solely for extended hours. Check provider coverage, daily change and price freshness before attempting further consolidation.
