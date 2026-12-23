# Stock

Search stocks and cryptocurrencies, check quotes and price charts, and manage your watchlist in Wox. Supports mainland China, Hong Kong, US, and cryptocurrency markets.

Runs inside Wox's sandboxed WebAssembly (`wasm32-wasip1`) runtime with zero host filesystem/process access and explicit network/capability permissions.

![Stock watchlist and quotes](screenshot-home.png)

![Stock price chart](screenshot-detail.png)

## Install

`Require Wox >= v2.5.2`

Open Wox and enter `wpm install stock` to install the plugin from the plugin store.

## Homepage widgets

In a Wox build with homepage widgets, open **Settings → Interface → Homepage → Manage widgets** and add **Stock → Watchlist**. Each card refreshes about once a minute while visible. Under **Sort**, keep watchlist order or sort by daily change, unrealized profit or loss, or percentage return. Each card sorts the full list before pagination, independently of launcher search. Select a stock to open its chart, or choose **Open watchlist** to see the full list.

Add **Stock → Stock chart** and enter **Stock codes**, for example `AAPL, 00700, 600519`. Separate codes with commas or spaces. Distinct symbols appear in input order, one per page. Scroll over the card or click a page dot to switch stocks. Choose a **Chart period** for each card: 1 day, 1 week, 1 month, 1 year (default), or 5 years. The header shows the latest price and daily change from the previous close for every period. Press Enter on the selected card to open the visible stock’s details for the same period.

## Build & Package (WASM)

Building this version requires a sibling Wox checkout with the homepage widget Rust SDK at `../Wox/wox.plugin.rust`.

```sh
rustup target add wasm32-wasip1
make test
make package
```
