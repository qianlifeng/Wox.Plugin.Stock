# Sharing Stock refresh work across widget surfaces

**Question** — When two surfaces use the same chart, does a single Stock call actually save HTTP requests? Count calls, outbound attempts and runtime starts separately.

## Replay

- MBP-M3Max-01, Mac15,11, Apple M3 Max (14 cores, 36 GiB), arm64, macOS 27.3 (26C62), built-in 3456 × 2234 Retina, battery at all checkpoints, Go 1.26.5.
- Freeze the working tree at the start of the investigation (`ce540d511` plus local search changes). A used that Core and installed Stock 1.5.2. B overlaid only the refresh-related Core sources and used Stock 1.5.3 installed through Wox. Both disposable builds used `sqlite_fts5,wox_automation,wox_ghostty`, `-X wox/util.ProdEnv=true` and the proposed 2.5.5 version for compatibility checks. The second pair incorporated the final scheduled dispatch guard and chart counters. No scheduled job ran in either pair.
- Use a fresh clone of one local profile snapshot (`wox.core/performance/macos/prepare.py`) for each run. Keep normal plugin networking, other plugins and the user's running Wox. Disable telemetry and point cloud sync at loopback. Run hidden, warm up for 12 s, then sample for 135 s. Shift the six Stock timestamps together so the oldest is 27 s old at startup, preserving their 2.72 s spread.
- Four homepage charts allow background updates. The desktop has one overlapping chart and one watchlist with auto refresh. Each interval is 60 s. Stock's Scheduled and background process grants are both off. These grants are independent of the card settings.
- Count Stock guest calls, WASM initialization starts and individual Stock HTTP attempts at `client.Do` after permission checks, including each batch item. Internal redirects are excluded. The reverse pair additionally counts chart requests using the range query parameter. Record only counters. Sample launcher physical footprint at 1 Hz and compute CPU from the main PID's user and system time over elapsed time (100% = one core).

## Observations in execution order

| Run | User input | Stock calls | HTTP / 2xx | Chart HTTP / 2xx | Stock / all WASM starts | CPU | Footprint median / sampled peak / end (MiB) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 · 1.5.2 | Yes | 4 | 124 / 74 | Unmeasured | 2 / 7 | 4.266% | 91.66 / 130.27 / 83.50 |
| B2 · 1.5.3 | Yes | 2 | 120 / 70 | Unmeasured | 2 / 7 | 1.640% | 82.69 / 98.81 / 77.28 |
| B3 · 1.5.3 | No | 2 | 120 / 70 | 16 / 16 | 2 / 7 | 1.154% | 86.44 / 108.81 / 84.66 |
| A4 · 1.5.2 | Yes | 4 | 124 / 74 | 20 / 20 | 2 / 7 | 1.469% | 78.63 / 90.70 / 78.60 |

All six persisted snapshots advanced in all four runs. The legacy path made two surface calls per cycle. Unified refresh (`wox.core/plugin/widgets.md`) made one. The existing scheduler already shared the WASM instance within a cycle. The reverse pair located the four saved requests in the overlapping chart's two series across two cycles. Non-chart traffic remained at 104 attempts per run, 54 with 2xx responses. A failed HTTP attempt can lead to fallback at another provider. The status counts alone do not identify the cause.

Both pairs saved 4 of 124 HTTP attempts (3.2%). The reverse pair saved 4 of 20 chart requests (20%). Three windows had user input. CPU was lower in both B runs, but memory moved in opposite directions across pairs. Do not pool these runs or infer a stable CPU or memory improvement.

## Decision

The [follow-up on Stock pricing](2026-12-26-macos-stock-quotes.md) identifies the failing provider and measures the revised plugin separately.

Keep explicit opt-in and per-card fallback deadlines. Measure pricing providers and retries separately before changing the scheduler again. Core tests (`wox.core/plugin/unified_refresh_test.go`) cover scheduled admission, manual follow-up and partial results. The Stock WASM test (`wox.core/plugin/host/wasm/wasm_stock_test.go`) uses simulated responses. With Scheduled, a watchlist and two identical charts, it counts one quote request and two series requests. The unrelated candidate adds none. That case is separate from the local profile measurements.
