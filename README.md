# Stock

Search stocks, check quotes and price charts, and manage your watchlist in Wox. Supports mainland China, Hong Kong, and US markets.

Runs inside Wox's sandboxed WebAssembly (`wasm32-wasip1`) runtime with zero host filesystem/process access and explicit network/capability permissions.

![Stock watchlist and quotes](screenshot-home.png)

![Stock price chart](screenshot-detail.png)

## Install

`Require Wox >= v2.5.0`

Open Wox and enter `wpm install stock` to install the plugin from the plugin store.

## Build & Package (WASM)

```sh
rustup target add wasm32-wasip1
make test
make package
```
