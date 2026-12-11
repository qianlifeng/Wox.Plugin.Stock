mod stock_chart;

use crate::instruments::{instrument_key, Instrument};
use crate::presentation::{format_fixed, signed_fixed};
use crate::providers::{quotes_with_fallback, Quote, TtlCache, WoxHttpFetcher, QUOTE_TTL_SECS};
use crate::{detail_query, now_secs, save_persisted_watchlist_quotes, StockPlugin};
use std::collections::HashMap;
use wox_plugin::{
    Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, PlainQuery, PluginResult,
    RunWidgetActionOption, WidgetAction, WidgetItem, WidgetSnapshot, WoxApi,
};

const WATCHLIST: &str = "watchlist";
const OPEN_WATCHLIST: &str = "open-watchlist";
// Wox paginates at most twelve items per card.
const MAX_ITEMS: usize = 12;

// Fetch once for all due instances. Fall back per symbol when only part of a batch succeeds.
pub(super) fn snapshots(
    plugin: &StockPlugin,
    ctx: &Context,
    api: &WoxApi,
    option: GetWidgetSnapshotsOption,
) -> PluginResult<GetWidgetSnapshotsResult> {
    let fetcher = WoxHttpFetcher { ctx, api };
    let mut snapshots = stock_chart::snapshots(
        &option.instances,
        |urls| fetcher.get_batch_text_with_timeout(urls, 2500),
        |key| api.get_translation(ctx, key),
    );
    let instances: Vec<_> = option
        .instances
        .into_iter()
        .filter(|r| r.widget_id == WATCHLIST)
        .collect();
    if !instances.is_empty() {
        let card = watchlist_snapshot(plugin, ctx, api, &option.reason)?;
        snapshots.extend(instances.into_iter().map(|r| WidgetSnapshot {
            instance_id: r.instance_id,
            ..card.clone()
        }));
    }
    Ok(GetWidgetSnapshotsResult { snapshots })
}

// The scheduled watchlist and homepage consume the same locally persisted quotes.
fn watchlist_snapshot(
    plugin: &StockPlugin,
    ctx: &Context,
    api: &WoxApi,
    reason: &str,
) -> PluginResult<WidgetSnapshot> {
    let (instruments, previous) = {
        let state = plugin.state.lock().map_err(|e| e.to_string())?;
        let instruments: Vec<_> = state.watchlist.iter().take(MAX_ITEMS).cloned().collect();
        (instruments, state.watchlist_quotes.clone())
    };
    // The scheduled task already polls the whole watchlist. With background operation
    // disabled, the widget must refresh its own symbols even after loading a disk cache.
    let use_scheduled = plugin.background_allowed && reason != "manual";
    let requested: Vec<_> = instruments
        .iter()
        .filter(|inst| !use_scheduled || !previous.contains_key(&instrument_key(inst)))
        .cloned()
        .collect();
    let quotes = quotes_with_fallback(
        &requested,
        &mut TtlCache::new(QUOTE_TTL_SECS),
        now_secs(),
        &WoxHttpFetcher { ctx, api },
        &mut Vec::new(),
    );
    let fresh: HashMap<_, _> = requested
        .iter()
        .zip(quotes)
        .filter_map(|(inst, quote)| Some((instrument_key(inst), quote?)))
        .collect();
    let card = watchlist_card(&instruments, &fresh, &previous, use_scheduled, |key| {
        api.get_translation(ctx, key)
    });
    if fresh.iter().any(|(key, q)| previous.get(key) != Some(q)) {
        let persisted = {
            let mut state = plugin.state.lock().map_err(|e| e.to_string())?;
            state.watchlist_quotes.extend(fresh);
            state.watchlist_quotes.clone()
        };
        save_persisted_watchlist_quotes(ctx, api, &persisted);
    }

    Ok(card)
}

// Build a list with an action for the full watchlist even when no symbols have been added.
fn watchlist_card(
    instruments: &[Instrument],
    quotes: &HashMap<String, Quote>,
    last_quotes: &HashMap<String, Quote>,
    use_scheduled: bool,
    translate: impl Fn(&str) -> String,
) -> WidgetSnapshot {
    let mut items = Vec::new();
    let mut actions = vec![WidgetAction {
        id: OPEN_WATCHLIST.into(),
        title: translate("widget_open_watchlist"),
        ..Default::default()
    }];
    let detail_label = translate("widget_view_details");
    let unavailable = translate("quote_unavailable");
    let cached = translate("widget_cached_quote");
    for inst in instruments {
        let key = instrument_key(inst);
        let fresh = quotes.get(&key);
        let quote = fresh.or_else(|| last_quotes.get(&key));
        let title = quote
            .map(|q| q.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&inst.name);
        let accessory = match quote {
            Some(q) => {
                let mut value = format_fixed(Some(q.price), 2);
                let change = signed_fixed(q.change_percent, 2);
                if !change.is_empty() {
                    value.push_str(&format!("  {change}%"));
                }
                if !use_scheduled && fresh.is_none() {
                    value.push_str(&format!(" · {cached}"));
                }
                value
            }
            None => unavailable.clone(),
        };
        let action = format!("detail/{key}");
        actions.push(WidgetAction {
            id: action.clone(),
            title: detail_label.replace("{stock}", title),
            ..Default::default()
        });
        items.push(WidgetItem {
            id: key,
            title: title.into(),
            subtitle: (title != inst.code).then(|| inst.code.clone()),
            accessory: Some(accessory),
            action_id: Some(action),
            ..Default::default()
        });
    }
    WidgetSnapshot {
        title: items.is_empty().then(|| translate("empty_watchlist_title")),
        items: Some(items),
        actions: Some(actions),
        ..Default::default()
    }
}

// Resolve cached action IDs against the current watchlist, including after a plugin restart.
pub(super) fn action_query(
    watchlist: &[Instrument],
    option: &RunWidgetActionOption,
) -> Option<PlainQuery> {
    if option.widget_id == stock_chart::ID {
        return stock_chart::action_query(option);
    }
    if option.widget_id != WATCHLIST {
        return None;
    }
    if option.action_id == OPEN_WATCHLIST {
        return Some(PlainQuery::input("stock "));
    }
    let key = option.action_id.strip_prefix("detail/")?;
    let stock = watchlist.iter().find(|inst| instrument_key(inst) == key)?;
    Some(detail_query(stock, "stock "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instruments::normalize_watchlist;
    use crate::providers::parse_eastmoney_single;

    #[test]
    fn partial_refresh_preserves_rows_and_marks_cached_prices() {
        let stocks = normalize_watchlist(
            r#"[{"market":"a","code":"600519"},{"market":"hk","code":"700"},{"market":"us","code":"AAPL"}]"#,
        );
        let quote = parse_eastmoney_single(r#"{"rc":0,"data":{"f43":21.75,"f170":-1.5}}"#)
            .unwrap()
            .pop()
            .unwrap();
        let card = watchlist_card(
            &stocks,
            &HashMap::from([(instrument_key(&stocks[0]), quote.clone())]),
            &HashMap::from([(instrument_key(&stocks[1]), quote)]),
            false,
            |key| key.to_owned(),
        );
        let rows = card.items.unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            ["600519", "00700", "AAPL"]
        );
        assert_eq!(rows[0].accessory.as_deref(), Some("21.75  -1.50%"));
        assert_eq!(
            rows[1].accessory.as_deref(),
            Some("21.75  -1.50% · widget_cached_quote")
        );
        assert_eq!(rows[2].accessory.as_deref(), Some("quote_unavailable"));
        let actions = card.actions.unwrap();
        for row in rows {
            assert!(actions
                .iter()
                .any(|a| Some(&a.id) == row.action_id.as_ref()));
        }
    }

    #[test]
    fn empty_watchlist_can_be_opened_but_removed_stocks_cannot() {
        let card = watchlist_card(&[], &HashMap::new(), &HashMap::new(), false, str::to_owned);
        assert!(card.items.unwrap().is_empty());
        assert_eq!(card.title.as_deref(), Some("empty_watchlist_title"));
        let mut action = RunWidgetActionOption {
            widget_id: WATCHLIST.into(),
            action_id: card.actions.unwrap()[0].id.clone(),
            ..Default::default()
        };
        assert_eq!(action_query(&[], &action).unwrap().query_text, "stock ");
        let stocks = normalize_watchlist(
            r#"[{"market":"a","code":"12345"},{"market":"hk","code":"12345"}]"#,
        );
        action.action_id = "detail/hk:12345".into();
        let query = action_query(&stocks, &action).unwrap();
        assert_eq!(query.query_text, "stock detail 12345");
        let stock: Instrument = serde_json::from_str(&query.context_data["stockDetail"]).unwrap();
        assert_eq!(stock, stocks[1]);
        assert!(action_query(&stocks[..1], &action).is_none());
        action.widget_id = "unknown".into();
        assert!(action_query(&stocks, &action).is_none());
    }
}
