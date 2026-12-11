use crate::instruments::{
    add_watch_item, normalize_instrument, remove_watch_item, Instrument, Market, RawInstrument,
    MARKETS,
};
use crate::providers::{quotes_with_fallback, search_with_fallback, TtlCache, WoxHttpFetcher};
use serde_json::{json, Map, Value};
use std::sync::{Arc, Mutex};
use wox_plugin::types::{InvokePluginToolHandlerOption, InvokePluginToolHandlerResult};
use wox_plugin::{Context, WoxApi};

pub fn handle_tool(
    ctx: &Context,
    api: &WoxApi,
    handler: &str,
    option: InvokePluginToolHandlerOption,
    watchlist: &mut Vec<Instrument>,
    cache: &Arc<Mutex<TtlCache>>,
    now_secs: u64,
    persist_watchlist: &dyn Fn(&Context, &WoxApi, Vec<Instrument>) -> bool,
) -> InvokePluginToolHandlerResult {
    match handler {
        "search_stocks" => search_tool(ctx, api, &option.arguments, cache, now_secs),
        "get_quotes" => quotes_tool(ctx, api, &option.arguments, cache, now_secs),
        "list_watchlist" => list_tool(watchlist),
        "add_watchlist" => add_tool(ctx, api, &option.arguments, watchlist, persist_watchlist),
        "remove_watchlist" => remove_tool(ctx, api, &option.arguments, watchlist, persist_watchlist),
        other => InvokePluginToolHandlerResult::err(
            "TOOL_NOT_FOUND",
            format!("unhandled manifest tool handler: {other}"),
        ),
    }
}

fn markets_for(selection: &str) -> Option<Vec<Market>> {
    if selection == "all" {
        return Some(MARKETS.to_vec());
    }
    Market::from_str(selection).map(|m| vec![m])
}

fn search_tool(
    ctx: &Context,
    api: &WoxApi,
    args: &Map<String, Value>,
    cache: &Arc<Mutex<TtlCache>>,
    now_secs: u64,
) -> InvokePluginToolHandlerResult {
    let text = args
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if text.is_empty() {
        return InvokePluginToolHandlerResult::err("INVALID_ARGUMENTS", "text is required");
    }
    let market_str = args
        .get("market")
        .and_then(|v| v.as_str())
        .unwrap_or("all");
    let Some(markets) = markets_for(market_str) else {
        return InvokePluginToolHandlerResult::err(
            "INVALID_ARGUMENTS",
            "market must be all, a, hk, us, or crypto",
        );
    };
    let fetcher = WoxHttpFetcher { ctx, api };
    let mut failures = Vec::new();
    let res = if let Ok(mut guard) = cache.lock() {
        search_with_fallback(text, &markets, &mut guard, now_secs, &fetcher, &mut failures)
    } else {
        return InvokePluginToolHandlerResult::err("EXECUTION_FAILED", "cache lock poisoned");
    };
    match res {
        Ok(found) => {
            let mut out = Map::new();
            out.insert("providerId".to_string(), json!(found.provider_id));
            out.insert("instruments".to_string(), json!(found.instruments));
            InvokePluginToolHandlerResult::ok(out)
        }
        Err(err) => InvokePluginToolHandlerResult::err("EXECUTION_FAILED", err),
    }
}

fn quotes_tool(
    ctx: &Context,
    api: &WoxApi,
    args: &Map<String, Value>,
    cache: &Arc<Mutex<TtlCache>>,
    now_secs: u64,
) -> InvokePluginToolHandlerResult {
    let raw_list = args
        .get("instruments")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let instruments: Vec<Instrument> = raw_list
        .into_iter()
        .filter_map(|v| serde_json::from_value::<RawInstrument>(v).ok())
        .filter_map(|r| normalize_instrument(&r))
        .take(20)
        .collect();
    if instruments.is_empty() {
        return InvokePluginToolHandlerResult::err(
            "INVALID_ARGUMENTS",
            "instruments must include code and market",
        );
    }
    let fetcher = WoxHttpFetcher { ctx, api };
    let mut failures = Vec::new();
    let quotes = if let Ok(mut guard) = cache.lock() {
        quotes_with_fallback(&instruments, &mut guard, now_secs, &fetcher, &mut failures)
    } else {
        return InvokePluginToolHandlerResult::err("EXECUTION_FAILED", "cache lock poisoned");
    };
    let rows: Vec<Value> = instruments
        .iter()
        .zip(quotes)
        .map(|(inst, quote)| match quote {
            Some(q) => json!({
                "code": inst.code,
                "market": inst.market,
                "name": if q.name.is_empty() { inst.name.as_str() } else { q.name.as_str() },
                "price": q.price,
                "change": q.change,
                "changePercent": q.change_percent,
                "currency": q.currency,
                "providerId": q.provider_id,
                "time": q.time,
                "available": true,
            }),
            None => json!({
                "code": inst.code,
                "market": inst.market,
                "name": inst.name,
                "available": false,
            }),
        })
        .collect();
    let mut out = Map::new();
    out.insert("quotes".to_string(), Value::Array(rows));
    InvokePluginToolHandlerResult::ok(out)
}

fn list_tool(watchlist: &[Instrument]) -> InvokePluginToolHandlerResult {
    let mut out = Map::new();
    out.insert("instruments".to_string(), json!(watchlist));
    InvokePluginToolHandlerResult::ok(out)
}

fn add_tool(
    ctx: &Context,
    api: &WoxApi,
    args: &Map<String, Value>,
    watchlist: &mut Vec<Instrument>,
    persist_watchlist: &dyn Fn(&Context, &WoxApi, Vec<Instrument>) -> bool,
) -> InvokePluginToolHandlerResult {
    let raw: RawInstrument = serde_json::from_value(Value::Object(args.clone())).unwrap_or_default();
    let result = add_watch_item(watchlist, &raw);
    if !result.added {
        let mut out = Map::new();
        out.insert("added".to_string(), Value::Bool(false));
        out.insert("reason".to_string(), json!(result.reason));
        return InvokePluginToolHandlerResult::ok(out);
    }
    if !persist_watchlist(ctx, api, result.list.clone()) {
        return InvokePluginToolHandlerResult::err("EXECUTION_FAILED", "Could not save the watchlist");
    }
    *watchlist = result.list;
    let mut out = Map::new();
    out.insert("added".to_string(), Value::Bool(true));
    out.insert("reason".to_string(), json!("added"));
    InvokePluginToolHandlerResult::ok(out)
}

fn remove_tool(
    ctx: &Context,
    api: &WoxApi,
    args: &Map<String, Value>,
    watchlist: &mut Vec<Instrument>,
    persist_watchlist: &dyn Fn(&Context, &WoxApi, Vec<Instrument>) -> bool,
) -> InvokePluginToolHandlerResult {
    let market = args
        .get("market")
        .and_then(|v| v.as_str())
        .and_then(Market::from_str);
    let code = args.get("code").and_then(|v| v.as_str()).unwrap_or("");
    let quote_id = args.get("quoteId").and_then(|v| v.as_str()).unwrap_or("");
    let result = remove_watch_item(watchlist, market, code, quote_id);
    if result.removed {
        if !persist_watchlist(ctx, api, result.list.clone()) {
            return InvokePluginToolHandlerResult::err(
                "EXECUTION_FAILED",
                "Could not save the watchlist",
            );
        }
        *watchlist = result.list;
    }
    let mut out = Map::new();
    out.insert("removed".to_string(), Value::Bool(result.removed));
    InvokePluginToolHandlerResult::ok(out)
}
