# Stock chart headers and Scheduled quotes on macOS

## Why the requests separated

[Stock 1.5.6](2026-12-26-macos-stock-spark.md) can reuse a current US Yahoo quote with a daily change percentage when building a multi-day chart in the same refresh. A candidate can use a series already requested by another widget. It cannot request its own missing history. In the original runs Scheduled saw six candidates and no required cards, so only the watchlist received a new snapshot. The charts woke the plugin separately.

A Scheduled job uses a fixed clock. Each widget fallback starts when Core accepts a snapshot. With the same 60 s interval on both, even a fraction of a second spent fetching data makes the next fallback land after the next Scheduled tick. The offset can survive a restart.

The revised Core includes authorized, regularly refreshing cards of the same period in the Scheduled request. A fallback due earlier still runs. On the first tick a recently updated chart can refresh again. Manual and resize requests, different intervals, denied background work and failure backoff keep their independent rules. The change applies to opted-in unified refresh plugins. Both builds used the same installed Stock 1.5.6 binary and settings.

## Replay

- MBP-M3Max-01, Mac15,11, Apple M3 Max, 14 cores, 36 GiB, arm64, macOS 27.3 (26C62), 3456 × 2234 Retina, battery power, Go 1.26.5. Wox base `55326d1a1` with local unified refresh changes, before and after the change in `wox.core/plugin/widgets.go`. Disposable builds used `sqlite_fts5,wox_automation,wox_ghostty`, `-X wox/util.ProdEnv=true` and version 2.5.5 for plugin eligibility.
- Use a fresh clone of one local Wox profile per run. Leave the user's Wox running. Keep other plugins and networking active, disable telemetry and redirect cloud sync to loopback in the test builds. The watchlist had 25 US instruments, one Hong Kong listing and one crypto asset. Scheduled was allowed. Four background homepage charts, one overlapping desktop chart and one desktop watchlist refreshed automatically.
- Set the oldest snapshot to 42 s before startup. Preserve the 34.32 s spread in the profile. Hide after two seconds, sample from second 12 after automation was ready. Count Stock calls, starts and attempts at Core's HTTP client, including individual URLs inside batches. Time each guest refresh including network waits. Sum separate calls within each minute. CPU uses user plus system time for the launcher PID over elapsed time, where 100% is one core. Sample physical footprint once per second. Record the presence of hardware input as a boolean.

## Measured requests and timing

A1 and A3 used the previous scheduler. B2 used the new scheduler. The first minute includes the initial fallbacks and the first Scheduled call. The next two columns start 72 and 132 s after automation became ready. Each cell lists HTTP attempts, guest calls and total guest wall time in milliseconds. A1 was a shorter initial check.

| Run | PID | Input | First minute | Second minute | Third minute | Other plugin HTTP | Last snapshot spread |
| --- | ---: | --- | --- | --- | --- | ---: | ---: |
| A1 | 70540 | Yes | 16 / 3 / 1943 | 12 / 2 / 878 | — | 7 | 7220.5 ms |
| B2 | 72130 | No | 21 / 3 / 3664 | 9 / 1 / 1078 | 9 / 1 / 1182 | 20 | 2.6 ms |
| A3 | 72303 | Yes | 16 / 3 / 3396 | 12 / 2 / 1396 | 12 / 2 / 1325 | 20 | 3864.1 ms |

All six widget timestamps advanced. Every run ended with 27 positive prices and all 25 US quotes matched the profile on price, percentage, source, exchange time and extended session data. There were no failed Stock HTTP attempts. Each guest call corresponded to one Stock WASM initialization.

The three B2 Scheduled calls each returned six snapshots. Two Spark requests, one Tencent request and one Binance request covered the watchlist. The charts used four history requests and one intraday request. Three additional intraday lookups disappeared because those daily prices came from Spark. A one-day chart still needs the series to draw its line.

## Launcher CPU and physical footprint

B2 and A3 ran for 185 s. Their steady samples cover seconds 72–192. A1 ran for 125 s and has only one steady minute, seconds 72–132. The full and steady ranges include all plugins. Footprint values are median / sampled peak / end in MiB.

| Run | Full CPU | Full footprint | Steady CPU | Steady tree CPU | Steady footprint |
| --- | ---: | --- | ---: | ---: | --- |
| A1 | 1.225% | 73.92 / 85.44 / 71.91 | 1.143% | 1.183% | 72.14 / 84.06 / 79.44 |
| B2 | 0.987% | 76.83 / 94.75 / 76.19 | 0.910% | 0.952% | 76.56 / 94.75 / 75.86 |
| A3 | 1.169% | 77.60 / 90.69 / 74.70 | 0.931% | 0.977% | 77.38 / 89.70 / 74.63 |

## Decision

Keep the aligned schedule. In the last two minutes of the equal-length runs, attempts fell from 12 to nine per minute and WASM starts from two to one. Summed guest time averaged 1,360.5 ms in A3 and 1,130 ms in B2. The shorter A1 check was faster than either, so the timing difference may reflect network conditions. The quote passes for different markets are still sequential and finish before the chart downloads begin.

There is a first-minute cost. Both versions first refreshed the watchlist and then five charts before the first Scheduled tick. B2 also requested five chart series at that tick to align future work. Starting with staggered snapshots cost 21 attempts in B2 versus 16 in A3. Over the entire 185 s the total was 39 versus 40 attempts, five versus seven calls and 5,924 versus 6,117 ms. A larger saving requires a longer uninterrupted session.

There is no clear launcher CPU or memory improvement. The steady medians differed by less than one MiB, and the sampled peak was 5.05 MiB higher in B2. Input occurred in A3 and other plugins ran in both processes. The test covered the closed market. Chart redraws across a live session change and behavior on an extended network outage remain unmeasured.

## Follow-up with a launcher memory timeline

The previous 5.05 MiB difference was between two sampled maxima. That recording
had no synchronized event log, so the original peak cannot be attributed
retrospectively. These are fresh launches with independent run labels.

Use the same MBP-M3Max-01, OS, display, battery, Go version, source variants,
version override and Stock 1.5.6 described above. Start with a fresh real
profile snapshot and reproduce the earlier 42 s age and 34.32 s offset for the
six Stock widgets in each disposable copy. Preserve the network, other plugins
and daily Wox process. Sample the launcher every 50 ms and at plugin call and
WASM lifetime boundaries. Capture physical footprint, Go runtime metrics, GC
completion events and wazero executable mappings. Never trigger an extra GC.
Use only periodic samples for the median. Include boundaries in the peak.

Each 185 s observation starts 10 s after hiding the launcher. Analyze seconds
60–180 within the observation. The last three columns are physical footprint
around the Scheduled call associated with that peak. Compare 0.5 s before
Stock starts loading with the peak and the sample 7 s after loading starts.
All memory values are MiB.

| Run | PID | Input | Stock / other HTTP | Median | Peak time (s) | Before | Peak | After |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 previous | 75826 | No | 24 / 10 | 69.02 | 171.030 | 68.95 | 83.08 | 70.83 |
| B1 aligned | 76187 | Yes | 18 / 6 | 83.28 | 170.651 | 81.53 | 94.42 | 81.52 |
| B2 aligned | 76510 | Yes | 18 / 5 | 75.00 | 108.744 | 74.99 | 87.02 | 74.99 |
| A2 previous | 76764 | No | 24 / 4 | 77.94 | 108.810 | 78.77 | 90.11 | 77.88 |

Both aligned runs registered hardware input. The other plugins had different
work due as cached timestamps aged. Avoid pooling these launches. All six
Stock widgets advanced and 27 prices remained in cache. The aligned runs used
one Stock instance and nine requests per steady minute. The previous runs
used two instances and 12 requests. Peak logical guest memory for Stock was
1.625 MiB in B1 and 1.6875 MiB in the other three launches.

B1 reached 94.42 MiB. At 168.880 s, the Stock instance was gone. At 170.634 s
the launcher was at 91.60 MiB while RSS Reader was waiting on HTTP. Crypto
Portfolio loaded, increasing mapped code from 5.72 to 8.39 MiB. Footprint
rose another 2.82 MiB while Go retained memory held at 41.19 MiB. The
executable mappings include modules awaiting finalization. At 170.685 s
they fell to 4.58 MiB, then to zero at 172.983 s. The launcher was back to
81.52 MiB. The one-second sampler saw only 92.13 MiB during this window.

A1 peaked during RSS Reader's batch processing after Stock was already
unloaded. Between 170.131 s and 171.030 s RSS linear memory went from 1.88
to 4.75 MiB. Go retained memory went from 34.94 to 42.78 MiB. The RSS
instance then closed and physical footprint fell by 3.75 MiB. Logical
linear bytes, mapped code and Go retained memory cannot be summed to
derive physical footprint.

### Matching the cache ages

Two additional 63 s trials used new private copies. Preserve the age at
snapshot time of the other widgets and advance RSS sync ages by 130 s in
both copies to make a batch due on the first Scheduled tick. Both trials had
hardware input. A3 (PID 79483) and B3 (PID 79586) each made six RSS requests.
Inspect seconds 45–58. This is the first alignment tick, separate from the
steady comparison. Both versions had already refreshed the charts earlier.
Measure IOSurface allocation sizes in these two disposable builds only.
Time the host's batch response encoding separately from the copy into WASM.

| Observation | A3 previous | B3 aligned |
| --- | ---: | ---: |
| Physical footprint before / peak / after (MiB) | 71.88 / 87.17 / 70.81 | 74.61 / 86.30 / 76.38 |
| Stock drawing buffer increase at the tick (MiB) | 2.99 | 3.43 |
| Physical change across those draws (MiB) | +3.02 | +3.45 |
| RSS encoded response (bytes) | 1,405,280 | 1,405,273 |
| Go cumulative allocation during RSS encoding (MiB) | 8.13 | 7.95 |
| Physical change during RSS encoding (MiB) | +6.53 | +4.78 |
| Physical change during copy to RSS guest (MiB) | +1.13 | +1.13 |

The extra 0.44 MiB of surfaces matches a separate chart draw observed in
both runs. The aligned tick submits both desktop windows together. In B3
the additional Stock chart batch was 133,820 bytes. Go allocated 0.70 MiB
during encoding, and physical footprint moved by 0.06 MiB across encoding
and copying. The RSS batch started about 2.67 s after Stock's guest closed.
During that encoding window there was no active Stock instance. Allocation
deltas are for the whole launcher within each recorded interval. A per-stack
allocation profile would be needed to attribute every byte.

**Decision** — Keep the aligned schedule. The observed difference changes
sign across runs. Neither the measured Stock guest growth nor the incremental
drawing buffers explain a repeatable 5 MiB penalty. The larger transient
costs worth investigating separately are large HTTP batch encoding in the
WASM host and executable mappings overlapping other plugin starts.
