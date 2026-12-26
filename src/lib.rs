mod detail;
mod history;
mod instruments;
mod presentation;
mod providers;
mod tools;
mod widget;

use crate::detail::{create_detail_result, period_refinement, valid_period};
use crate::instruments::{
    add_watch_item, instrument_key, normalize_instrument, normalize_watchlist, position_value,
    remove_watch_item, same_instrument, Instrument, RawInstrument, MARKETS,
};
use crate::presentation::{
    action_add_icon, action_code_icon, action_detail_icon, action_open_icon, action_position_icon,
    action_price_icon, action_remove_icon, badge_svg, context_data, format_price,
    format_relative_time, is_position_sort, logo_icon, order_quote_rows, primary_hotkey,
    query_text, quote_badge_widths, quote_badges, quote_icon, selected_sort, POSITION_SORT_KEYS,
    SORT_CHANGE_ASC, SORT_CHANGE_DESC, SORT_DEFAULT,
};
use crate::providers::{
    currency_for_market, market_provider_order, quotes_with_fallback, search_with_fallback, Quote,
    TtlCache, WoxHttpFetcher, QUOTE_TTL_SECS,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use wox_plugin::types::{
    CopyParams, InitParams, LogLevel, OpenUrlOption, PlainQuery, Query, QueryLayout,
    QueryRefinement, QueryRefinementOption, QueryResponse, QueryResult, QueryResultAction,
    QueryResultRestore, QueryResultTail, ReadCacheOption, RefreshQueryParam,
    RestoreQueryResultRequest, SetSettingOption, ShowToastMsgOption, UpdatableResult, WoxImage,
    WriteCacheOption,
};
use wox_plugin::{export_wox_plugin, Context, PluginResult, WoxApi, WoxPlugin};

const SETTING_WATCHLIST: &str = "watchlist";
const CACHE_KEY_WATCHLIST_QUOTES: &str = "watchlist_quotes";

#[derive(Clone)]
struct VisibleRow {
    instrument: Instrument,
    quote: Option<Quote>,
    result: QueryResult,
}

struct SharedState {
    platform: String,
    watchlist: Vec<Instrument>,
    watchlist_quotes: HashMap<String, Quote>,
    visible_results: Vec<VisibleRow>,
    visible_sort: String,
    query_raw: String,
    query_ctx: Option<Context>,
    tail_color: String,
    labels_cache: HashMap<String, String>,
    doc_seq: u64,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            platform: String::new(),
            watchlist: Vec::new(),
            watchlist_quotes: HashMap::new(),
            visible_results: Vec::new(),
            visible_sort: SORT_DEFAULT.to_string(),
            query_raw: String::new(),
            query_ctx: None,
            tail_color: "#E5E7EB".to_string(),
            labels_cache: HashMap::new(),
            doc_seq: 0,
        }
    }
}

pub struct StockPlugin {
    state: Arc<Mutex<SharedState>>,
    cache: Arc<Mutex<TtlCache>>,
    logo_cache: Arc<Mutex<HashMap<String, WoxImage>>>,
}

impl Default for StockPlugin {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(SharedState::default())),
            cache: Arc::new(Mutex::new(TtlCache::new(QUOTE_TTL_SECS))),
            logo_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn manifest_i18n_en() -> HashMap<String, String> {
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("../plugin.json")).unwrap_or_default();
    let mut map = HashMap::new();
    if let Some(obj) = raw["I18n"]["en_US"].as_object() {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

fn translate_key(ctx: &Context, api: &WoxApi, key: &str, fallback: &HashMap<String, String>) -> String {
    let val = api.get_translation(ctx, key);
    if !val.is_empty() && val != key && !val.starts_with("i18n:") {
        return val;
    }
    fallback
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

fn load_labels(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<SharedState>>) -> HashMap<String, String> {
    let fallback = manifest_i18n_en();
    let mut keys: Vec<String> = vec![
        "sort",
        "sort_default",
        "sort_desc",
        "sort_asc",
        "market_a",
        "market_hk",
        "market_us",
        "market_crypto",
        "empty_watchlist_title",
        "empty_watchlist_sub",
        "empty_title",
        "empty_sub",
        "error_title",
        "quote_unavailable",
        "source_tencent",
        "source_yahoo",
        "source_binance",
        "relative_now",
        "relative_minute",
        "relative_minutes",
        "relative_hour",
        "relative_hours",
        "relative_day",
        "relative_days",
        "session_pre",
        "session_post",
        "notify_copied",
        "notify_added",
        "notify_removed",
        "notify_exists",
        "notify_full",
        "notify_copy_failed",
        "notify_open_failed",
        "notify_save_failed",
        "notify_invalid_position",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    for k in POSITION_SORT_KEYS {
        keys.push(format!("sort_{k}"));
        keys.push(format!("sort_{k}_short"));
    }
    let mut out = HashMap::with_capacity(keys.len());
    for key in keys {
        out.insert(key.clone(), translate_key(ctx, api, &key, &fallback));
    }
    if let Ok(mut guard) = state.lock() {
        guard.labels_cache = out.clone();
    }
    out
}

fn persist_watchlist(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    next: Vec<Instrument>,
) -> bool {
    let json_val = match serde_json::to_string(&next) {
        Ok(s) => s,
        Err(_) => return false,
    };
    let res = api.set_setting(
        ctx,
        SetSettingOption::new(SETTING_WATCHLIST, json_val).platform_specific(false),
    );
    if !res.success {
        api.log(
            ctx,
            LogLevel::Error,
            format!("watchlist save failed: {}", res.err_msg),
        );
        let fallback = manifest_i18n_en();
        let msg = translate_key(ctx, api, "notify_save_failed", &fallback);
        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
        return false;
    }
    if let Ok(mut guard) = state.lock() {
        guard.watchlist = next;
    }
    true
}

fn build_sort_refinement(
    platform: &str,
    labels: &HashMap<String, String>,
    watchlist_mode: bool,
) -> QueryRefinement {
    let label = |k: &str| labels.get(k).cloned().unwrap_or_else(|| k.to_string());
    let mut options = vec![
        QueryRefinementOption::new(SORT_DEFAULT, label("sort_default")),
        QueryRefinementOption::new(SORT_CHANGE_DESC, label("sort_desc")),
        QueryRefinementOption::new(SORT_CHANGE_ASC, label("sort_asc")),
    ];
    if watchlist_mode {
        for key in POSITION_SORT_KEYS {
            // Retain the full settings label as a search alias for the compact picker.
            options.push(
                QueryRefinementOption::new(*key, label(&format!("sort_{key}_short")))
                    .with_keywords(vec![label(&format!("sort_{key}"))]),
            );
        }
    }
    QueryRefinement::single_select("sort", label("sort"), options)
        .with_hotkey(primary_hotkey(platform, "s"))
        .with_default_value(vec![SORT_DEFAULT.to_string()])
        .with_persist(false)
}

// Carry the resolved instrument so identical codes in different markets open the correct chart.
fn detail_query(instrument: &Instrument, return_query: &str) -> PlainQuery {
    let trigger = if return_query
        .split_whitespace()
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("gp"))
    {
        "gp"
    } else {
        "stock"
    };
    let text = format!("{trigger} detail {}", instrument.code);
    let data = HashMap::from([
        (
            "stockDetail".into(),
            serde_json::to_string(instrument).unwrap_or_default(),
        ),
        ("stockQuery".into(), text.clone()),
        ("stockReturnQuery".into(), return_query.into()),
    ]);
    PlainQuery::input(text).with_context_data(data)
}

fn build_quote_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
    instrument: &Instrument,
    quote: Option<&Quote>,
    watchlist: &[Instrument],
    platform: &str,
    tail_color: &str,
    labels: &HashMap<String, String>,
    score: i64,
    raw_query: &str,
    widths: Option<&[f64; 5]>,
    now: u64,
) -> QueryResult {
    let ctx_data = context_data(instrument);
    let safe_key: String = instrument_key(instrument)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let watched = watchlist.iter().find(|row| same_instrument(row, instrument));
    let market_label = labels
        .get(&format!("market_{}", instrument.market.as_str()))
        .map(String::as_str)
        .unwrap_or(instrument.market.as_str());
    let source_label = quote
        .map(|q| {
            labels
                .get(q.provider_id.label_key())
                .map(String::as_str)
                .unwrap_or(q.provider_id.as_str())
        })
        .unwrap_or("");

    let mut actions: Vec<QueryResultAction> = Vec::new();

    // Default: open detail chart view.
    let detail_inst = instrument.clone();
    let detail_raw_query = raw_query.to_string();
    let detail_ctx_data = ctx_data.clone();
    actions.push(
        api.action(ctx, "i18n:action_detail", move |act_ctx, wox_api, _| {
            wox_api.change_query(act_ctx, detail_query(&detail_inst, &detail_raw_query));
        })
        .with_icon(action_detail_icon())
        .with_default(true)
        .with_prevent_hide(true)
        .with_context_data(detail_ctx_data),
    );

    if let Some(watched_inst) = watched.cloned() {
        let currency = quote
            .map(|q| q.currency.as_str())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| currency_for_market(watched_inst.market))
            .to_string();
        let pos_inst = watched_inst.clone();
        let state_pos = Arc::clone(state);
        let cache_pos = Arc::clone(cache);
        let form = vec![
            json!({
                "Type": "textbox",
                "Value": {
                    "Key": "avgCost",
                    "Label": "i18n:column_avg_cost",
                    "Suffix": currency,
                    "DefaultValue": watched_inst.avg_cost,
                    "MaxLines": 1
                }
            }),
            json!({
                "Type": "textbox",
                "Value": {
                    "Key": "shares",
                    "Label": "i18n:column_shares",
                    "DefaultValue": watched_inst.shares,
                    "MaxLines": 1
                }
            }),
        ];
        actions.push(
            api.form_action(ctx, "i18n:action_position", move |act_ctx, wox_api, form_ctx| {
                let raw_cost = form_ctx.values.get("avgCost").map(String::as_str).unwrap_or("");
                let raw_shares = form_ctx.values.get("shares").map(String::as_str).unwrap_or("");
                let (Some(avg_cost), Some(shares)) = (position_value(raw_cost), position_value(raw_shares)) else {
                    let fallback = manifest_i18n_en();
                    let msg = translate_key(act_ctx, wox_api, "notify_invalid_position", &fallback);
                    wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
                    return;
                };
                let next_list = {
                    let Ok(guard) = state_pos.lock() else {
                        return;
                    };
                    if !guard.watchlist.iter().any(|r| same_instrument(r, &pos_inst)) {
                        return;
                    }
                    guard
                        .watchlist
                        .iter()
                        .map(|r| {
                            if same_instrument(r, &pos_inst) {
                                let mut updated = r.clone();
                                updated.avg_cost = avg_cost.clone();
                                updated.shares = shares.clone();
                                updated
                            } else {
                                r.clone()
                            }
                        })
                        .collect::<Vec<_>>()
                };
                if persist_watchlist(act_ctx, wox_api, &state_pos, next_list) {
                    update_visible_result(act_ctx, wox_api, &state_pos, &cache_pos, &pos_inst);
                }
            })
            .with_icon(action_position_icon())
            .with_prevent_hide(true)
            .with_context_data(context_data(&watched_inst))
            .with_form(form),
        );

        let rm_inst = watched_inst.clone();
        let state_rm = Arc::clone(state);
        let cache_rm = Arc::clone(cache);
        actions.push(
            api.action(ctx, "i18n:action_remove", move |act_ctx, wox_api, _| {
                let removed = {
                    let Ok(guard) = state_rm.lock() else {
                        return;
                    };
                    remove_watch_item(
                        &guard.watchlist,
                        Some(rm_inst.market),
                        &rm_inst.code,
                        &rm_inst.quote_id,
                    )
                };
                if !removed.removed {
                    return;
                }
                if persist_watchlist(act_ctx, wox_api, &state_rm, removed.list) {
                    let fallback = manifest_i18n_en();
                    let msg = translate_key(act_ctx, wox_api, "notify_removed", &fallback);
                    wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
                    update_visible_result(act_ctx, wox_api, &state_rm, &cache_rm, &rm_inst);
                }
            })
            .with_icon(action_remove_icon())
            .with_prevent_hide(true)
            .with_context_data(ctx_data.clone()),
        );
    } else {
        let add_inst = instrument.clone();
        let state_add = Arc::clone(state);
        let cache_add = Arc::clone(cache);
        actions.push(
            api.action(ctx, "i18n:action_add", move |act_ctx, wox_api, _| {
                let raw = RawInstrument {
                    market: add_inst.market.as_str().to_string(),
                    code: serde_json::Value::String(add_inst.code.clone()),
                    name: add_inst.name.clone(),
                    quote_id: add_inst.quote_id.clone(),
                    ..Default::default()
                };
                let added = {
                    let Ok(guard) = state_add.lock() else {
                        return;
                    };
                    add_watch_item(&guard.watchlist, &raw)
                };
                let fallback = manifest_i18n_en();
                if !added.added {
                    let key = if added.reason == "full" {
                        "notify_full"
                    } else {
                        "notify_exists"
                    };
                    let msg = translate_key(act_ctx, wox_api, key, &fallback);
                    wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
                    return;
                }
                if persist_watchlist(act_ctx, wox_api, &state_add, added.list) {
                    let msg = translate_key(act_ctx, wox_api, "notify_added", &fallback);
                    wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
                    update_visible_result(act_ctx, wox_api, &state_add, &cache_add, &add_inst);
                }
            })
            .with_icon(action_add_icon())
            .with_prevent_hide(true)
            .with_context_data(ctx_data.clone()),
        );
    }

    if let Some(q) = quote {
        let price_text = format_price(Some(q.price));
        actions.push(
            api.action(ctx, "i18n:action_copy_price", move |act_ctx, wox_api, _| {
                wox_api.copy(act_ctx, CopyParams::text(price_text.clone()));
                let fallback = manifest_i18n_en();
                let msg = translate_key(act_ctx, wox_api, "notify_copied", &fallback);
                wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
            })
            .with_icon(action_price_icon())
            .with_hotkey(primary_hotkey(platform, "enter"))
            .with_context_data(ctx_data.clone()),
        );
    }

    let code_text = instrument.code.clone();
    actions.push(
        api.action(ctx, "i18n:action_copy_code", move |act_ctx, wox_api, _| {
            wox_api.copy(act_ctx, CopyParams::text(code_text.clone()));
            let fallback = manifest_i18n_en();
            let msg = translate_key(act_ctx, wox_api, "notify_copied", &fallback);
            wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
        })
        .with_icon(action_code_icon())
        .with_context_data(ctx_data.clone()),
    );

    let page_url = quote
        .map(|q| q.page_url.clone())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| {
            market_provider_order(instrument.market)
                .first()
                .map(|p| p.page_url(instrument))
                .unwrap_or_default()
        });
    if !page_url.is_empty() {
        actions.push(
            api.action(ctx, "i18n:action_open", move |act_ctx, wox_api, _| {
                let res = wox_api.open_url(act_ctx, OpenUrlOption::new(page_url.clone()));
                if !res.success {
                    let fallback = manifest_i18n_en();
                    let msg = translate_key(act_ctx, wox_api, "notify_open_failed", &fallback);
                    wox_api.show_toast_msg(act_ctx, ShowToastMsgOption::new(msg));
                }
            })
            .with_icon(action_open_icon())
            .with_context_data(ctx_data.clone()),
        );
    }

    let updated = quote
        .map(|q| format_relative_time(q.time, now, labels))
        .unwrap_or_default();
    let badges = quote_badges(watched, quote, labels);
    let computed_widths = quote_badge_widths(std::slice::from_ref(&badges));
    let col_widths = widths.unwrap_or(&computed_widths);
    // Five aligned badges can scroll the leading digits of the holding out of view.
    // Use the same column layout across all rows, including missing session quotes.
    let inline_position = col_widths.iter().all(|width| *width > 0.0);
    let mut tails = Vec::new();
    if let Some(first_visible) = badges.iter().position(|b| !b.text.is_empty()) {
        for (idx, badge) in badges.iter().enumerate() {
            if (idx == 0 && inline_position) || idx < first_visible || col_widths[idx] <= 0.0 {
                continue;
            }
            let session = if badge.text.is_empty() {
                None
            } else {
                badge.session.as_deref()
            };
            let svg = badge_svg(
                &badge.text,
                badge.change,
                col_widths[idx],
                tail_color,
                session,
            );
            tails.push(
                QueryResultTail::image(WoxImage::svg(svg.markup))
                    .with_size(svg.width, svg.height)
                    .with_tooltip(badge.text.clone()),
            );
        }
    }

    let title = quote
        .map(|q| q.name.as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(&instrument.name)
        .to_string();
    let fallback_sub = if quote.is_some() {
        ""
    } else {
        labels
            .get("quote_unavailable")
            .map(String::as_str)
            .unwrap_or("")
    };
    let subtitle = [
        instrument.code.as_str(),
        if inline_position { &badges[0].text } else { "" },
        market_label,
        if source_label.is_empty() {
            fallback_sub
        } else {
            source_label
        },
        updated.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");

    QueryResult::new(title)
        .with_id(format!("stock-{safe_key}"))
        .with_subtitle(subtitle)
        .with_icon(logo_icon(instrument).unwrap_or_else(|| quote_icon(quote.and_then(|q| q.change))))
        .with_score(score)
        .with_identity_key(format!("stock:{}:{}", instrument.market.as_str(), instrument.code))
        .with_restore(
            QueryResultRestore::new()
                .with_data(ctx_data)
                .with_dynamic(true),
        )
        .with_tails(tails)
        .with_actions(actions)
}

fn compute_badge_widths(
    rows: &[(Instrument, Option<Quote>)],
    watchlist: &[Instrument],
    labels: &HashMap<String, String>,
) -> [f64; 5] {
    let badge_rows: Vec<_> = rows
        .iter()
        .map(|(inst, quote)| {
            let holding = watchlist.iter().find(|item| same_instrument(item, inst));
            quote_badges(holding, quote.as_ref(), labels)
        })
        .collect();
    quote_badge_widths(&badge_rows)
}

fn update_visible_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
    instrument: &Instrument,
) {
    let labels = load_labels(ctx, api, state);
    let now = now_secs();
    let (visible_copy, watchlist, platform, tail_color, raw_query) = {
        let mut guard = match state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        let new_quote = guard
            .watchlist_quotes
            .get(&instrument_key(instrument))
            .cloned();
        let mut found = false;
        for row in &mut guard.visible_results {
            if same_instrument(&row.instrument, instrument) {
                if let Some(q) = new_quote.clone() {
                    row.quote = Some(q);
                }
                found = true;
            }
        }
        if !found {
            return;
        }
        (
            guard.visible_results.clone(),
            guard.watchlist.clone(),
            guard.platform.clone(),
            guard.tail_color.clone(),
            guard.query_raw.clone(),
        )
    };
    render_visible_results(
        ctx,
        api,
        state,
        cache,
        &visible_copy,
        &watchlist,
        &platform,
        &tail_color,
        &raw_query,
        &labels,
        now,
    );
}

fn render_visible_results(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
    visible_copy: &[VisibleRow],
    watchlist: &[Instrument],
    platform: &str,
    tail_color: &str,
    raw_query: &str,
    labels: &HashMap<String, String>,
    now: u64,
) {
    let pairs: Vec<(Instrument, Option<Quote>)> = visible_copy
        .iter()
        .map(|r| (r.instrument.clone(), r.quote.clone()))
        .collect();
    let widths = compute_badge_widths(&pairs, watchlist, labels);
    let mut updated_rows = Vec::with_capacity(visible_copy.len());
    for row in visible_copy {
        let mut updated = build_quote_result(
            ctx,
            api,
            state,
            cache,
            &row.instrument,
            row.quote.as_ref(),
            watchlist,
            platform,
            tail_color,
            labels,
            row.result.score,
            raw_query,
            Some(&widths),
            now,
        );
        // Keep existing action IDs so open forms stay addressable across refreshes.
        let prev_ids: HashMap<&str, &str> = row
            .result
            .actions
            .iter()
            .map(|a| (a.name.as_str(), a.id.as_str()))
            .collect();
        for act in &mut updated.actions {
            if let Some(prev) = prev_ids.get(act.name.as_str()) {
                act.id = (*prev).to_string();
            }
        }
        updated.id = row.result.id.clone();
        api.update_result(
            ctx,
            UpdatableResult::new(updated.id.clone())
                .with_title(updated.title.clone())
                .with_subtitle(updated.sub_title.clone())
                .with_icon(updated.icon.clone())
                .with_tails(updated.tails.clone())
                .with_actions(updated.actions.clone()),
        );
        updated_rows.push(VisibleRow {
            instrument: row.instrument.clone(),
            quote: row.quote.clone(),
            result: updated,
        });
    }
    if let Ok(mut guard) = state.lock() {
        guard.visible_results = updated_rows;
    }
}

// A retired provider can leave an unreadable row in an otherwise valid cache.
// Decode individual records only when the fast path fails.
fn decode_quote_cache(data: &str) -> HashMap<String, Quote> {
    if let Ok(quotes) = serde_json::from_str(data) {
        return quotes;
    }
    serde_json::from_str::<HashMap<String, serde_json::Value>>(data)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(key, value)| Some((key, serde_json::from_value(value).ok()?)))
        .collect()
}

fn load_persisted_watchlist_quotes(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
) {
    let res = api.read_cache(ctx, ReadCacheOption::new(CACHE_KEY_WATCHLIST_QUOTES));
    if !res.success || !res.found || res.data.is_empty() {
        return;
    }
    let parsed = decode_quote_cache(&res.data);
    let now = now_secs();
    let Ok(mut guard) = state.lock() else {
        return;
    };
    let allowed: HashSet<String> = guard.watchlist.iter().map(instrument_key).collect();
    for (k, q) in parsed {
        if !allowed.contains(&k) {
            continue;
        }
        if let Ok(mut c) = cache.lock() {
            c.set_quote(
                crate::providers::quote_cache_key(q.provider_id, &q.symbol),
                q.clone(),
                now,
            );
        }
        guard.watchlist_quotes.insert(k, q);
    }
}

fn save_persisted_watchlist_quotes(
    ctx: &Context,
    api: &WoxApi,
    quotes: &HashMap<String, Quote>,
) {
    let Ok(json) = serde_json::to_string(quotes) else {
        return;
    };
    let res = api.write_cache(ctx, WriteCacheOption::new(CACHE_KEY_WATCHLIST_QUOTES, json));
    if !res.success && !res.err_msg.is_empty() {
        api.log(
            ctx,
            LogLevel::Error,
            format!("watchlist cache write failed: {}", res.err_msg),
        );
    }
}

fn refresh_watchlist_quotes(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
) -> HashMap<String, Quote> {
    let items = {
        let Ok(mut guard) = state.lock() else {
            return HashMap::new();
        };
        if guard.watchlist.is_empty() {
            guard.watchlist_quotes.clear();
            return HashMap::new();
        }
        guard.watchlist.clone()
    };

    let now = now_secs();
    let fetcher = WoxHttpFetcher { ctx, api };
    let mut fresh_cache = TtlCache::new(QUOTE_TTL_SECS);
    let mut failures = Vec::new();
    let quotes = quotes_with_fallback(&items, &mut fresh_cache, now, &fetcher, &mut failures);

    let priced = quotes.iter().filter(|q| q.is_some()).count();
    api.log(
        ctx,
        LogLevel::Info,
        format!("watchlist refresh count={} priced={priced}", items.len()),
    );

    let fresh = items
        .iter()
        .zip(quotes)
        .filter_map(|(item, quote)| Some((instrument_key(item), quote?)))
        .collect();
    apply_watchlist_quotes(ctx, api, state, cache, &fresh, now);
    fresh
}

// A partial response keeps the last price for missing instruments, while cards
// can distinguish those cached rows from quotes obtained in the current pass.
fn apply_watchlist_quotes(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<SharedState>>,
    cache: &Arc<Mutex<TtlCache>>,
    fresh: &HashMap<String, Quote>,
    now: u64,
) {
    let (
        visible_copy,
        watchlist,
        platform,
        tail_color,
        raw_query,
        visible_sort,
        query_ctx,
        persisted_snapshot,
    ) = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        let live_keys: HashSet<String> = guard.watchlist.iter().map(instrument_key).collect();
        guard.watchlist_quotes.retain(|k, _| live_keys.contains(k));
        for (key, q) in fresh {
            if live_keys.contains(key) {
                if let Ok(mut c) = cache.lock() {
                    c.set_quote(
                        crate::providers::quote_cache_key(q.provider_id, &q.symbol),
                        q.clone(),
                        now,
                    );
                }
                guard.watchlist_quotes.insert(key.clone(), q.clone());
            }
        }
        let SharedState {
            watchlist,
            watchlist_quotes,
            visible_results,
            ..
        } = &mut *guard;
        let persisted_snapshot = watchlist_quotes.clone();
        for row in visible_results.iter_mut() {
            if watchlist
                .iter()
                .any(|w| same_instrument(w, &row.instrument))
            {
                if let Some(q) = watchlist_quotes.get(&instrument_key(&row.instrument)) {
                    row.quote = Some(q.clone());
                }
            }
        }
        (
            guard.visible_results.clone(),
            guard.watchlist.clone(),
            guard.platform.clone(),
            guard.tail_color.clone(),
            guard.query_raw.clone(),
            guard.visible_sort.clone(),
            guard.query_ctx.clone(),
            persisted_snapshot,
        )
    };
    save_persisted_watchlist_quotes(ctx, api, &persisted_snapshot);

    if visible_copy.is_empty() {
        return;
    }
    let publish_ctx = query_ctx.as_ref().unwrap_or(ctx);
    if is_position_sort(&visible_sort) {
        let wl_quotes: Vec<Option<Quote>> = watchlist
            .iter()
            .map(|w| {
                state
                    .lock()
                    .ok()
                    .and_then(|g| g.watchlist_quotes.get(&instrument_key(w)).cloned())
            })
            .collect();
        let ordered = order_quote_rows(&watchlist, &wl_quotes, &visible_sort);
        let order_changed = ordered.len() != visible_copy.len()
            || ordered
                .iter()
                .zip(&visible_copy)
                .any(|(o, v)| !same_instrument(&o.instrument, &v.instrument));
        if order_changed {
            api.refresh_query(
                publish_ctx,
                RefreshQueryParam::default().preserve_selected_index(true),
            );
            return;
        }
    }
    let labels = load_labels(publish_ctx, api, state);
    render_visible_results(
        publish_ctx,
        api,
        state,
        cache,
        &visible_copy,
        &watchlist,
        &platform,
        &tail_color,
        &raw_query,
        &labels,
        now,
    );
}

fn cached_quote_for(
    state: &SharedState,
    cache: &mut TtlCache,
    instrument: &Instrument,
    now: u64,
) -> Option<Quote> {
    let watched = state.watchlist_quotes.get(&instrument_key(instrument)).cloned();
    let mut priced: Option<Quote> = None;
    for &provider in crate::providers::market_provider_order(instrument.market) {
        let sym = provider.symbol_for(instrument);
        if sym.is_empty() {
            continue;
        }
        if let Some(q) = cache.get_quote(&crate::providers::quote_cache_key(provider, &sym), now) {
            if priced.as_ref().is_none_or(|cur| q.time > cur.time) {
                priced = Some(q);
            }
        }
    }
    match (watched, priced) {
        (Some(w), Some(p)) => Some(if p.time >= w.time { p } else { w }),
        (w, p) => p.or(w),
    }
}

impl WoxPlugin for StockPlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        let raw_wl = api.get_setting(ctx, SETTING_WATCHLIST);
        let watchlist = normalize_watchlist(&raw_wl);
        if let Ok(mut guard) = self.state.lock() {
            guard.platform = params.platform;
            guard.watchlist = watchlist;
        }
        load_persisted_watchlist_quotes(ctx, api, &self.state, &self.cache);
        let _ = load_labels(ctx, api, &self.state);

        let state_set = Arc::clone(&self.state);
        let cache_set = Arc::clone(&self.cache);
        api.on_setting_changed(ctx, move |cb_ctx, wox_api, key, value| {
            if key != SETTING_WATCHLIST {
                return;
            }
            if let Ok(mut guard) = state_set.lock() {
                guard.watchlist = normalize_watchlist(&value);
            }
            refresh_watchlist_quotes(cb_ctx, wox_api, &state_set, &cache_set);
        });

        Ok(())
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        let now = now_secs();
        let raw_query = if !query.raw_query.is_empty() {
            query.raw_query.clone()
        } else {
            let trig = if query.trigger_keyword.is_empty() {
                "stock"
            } else {
                query.trigger_keyword.as_str()
            };
            [trig, query.command.as_str(), query.search.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        };
        let colors = api.get_theme_colors(ctx);
        let platform = {
            let Ok(mut guard) = self.state.lock() else {
                return Ok(QueryResponse::default());
            };
            guard.query_ctx = Some(ctx.clone());
            guard.query_raw = raw_query.clone();
            if colors.text.starts_with('#') && colors.text.len() == 7 {
                guard.tail_color = colors.text;
            }
            guard.platform.clone()
        };
        let labels = load_labels(ctx, api, &self.state);
        let text = query_text(&query);
        let sort = selected_sort(&query, text.is_empty());
        let refinement = build_sort_refinement(&platform, &labels, text.is_empty());

        let detail_text = if query.command == "detail" {
            Some(text.clone())
        } else {
            let lower = text.to_ascii_lowercase();
            if lower == "detail" {
                Some(String::new())
            } else if lower.starts_with("detail ") {
                Some(text[7..].trim_start().to_string())
            } else {
                None
            }
        };

        if let Some(dt) = detail_text {
            if let Ok(mut guard) = self.state.lock() {
                guard.visible_results.clear();
            }
            if dt.trim().is_empty() {
                return Ok(QueryResponse::from_results(vec![QueryResult::new(
                    "i18n:detail_prompt_title",
                )
                .with_subtitle("i18n:detail_prompt_sub")
                .with_icon(quote_icon(None))]));
            }
            let mut instrument: Option<Instrument> = None;
            if query.context_data.get("stockQuery").map(String::as_str) == Some(raw_query.as_str())
            {
                if let Some(detail_json) = query.context_data.get("stockDetail") {
                    if let Ok(raw) = serde_json::from_str::<RawInstrument>(detail_json) {
                        if let Some(cand) = normalize_instrument(&raw) {
                            let valid_p = query
                                .context_data
                                .get("stockPeriod")
                                .is_some_and(|p| valid_period(p));
                            if valid_p || cand.code.eq_ignore_ascii_case(dt.trim()) {
                                instrument = Some(cand);
                            }
                        }
                    }
                }
            }
            if instrument.is_none() {
                let fetcher = WoxHttpFetcher { ctx, api };
                let mut failures = Vec::new();
                if let Ok(mut c) = self.cache.lock() {
                    if let Ok(found) =
                        search_with_fallback(&dt, MARKETS, &mut c, now, &fetcher, &mut failures)
                    {
                        instrument = found.instruments.into_iter().next();
                    }
                }
            }
            let Some(inst) = instrument else {
                let sub = labels.get("empty_sub").cloned().unwrap_or_default();
                return Ok(QueryResponse::from_results(vec![
                    QueryResult::new("i18n:empty_title")
                        .with_subtitle(sub)
                        .with_icon(quote_icon(None))
                        .with_score(1),
                ]));
            };

            let (quote, watchlist, doc_seq) = {
                let Ok(mut guard) = self.state.lock() else {
                    return Ok(QueryResponse::default());
                };
                guard.doc_seq += 1;
                let q = self
                    .cache
                    .lock()
                    .ok()
                    .and_then(|mut c| cached_quote_for(&guard, &mut c, &inst, now));
                (q, guard.watchlist.clone(), guard.doc_seq)
            };
            let trigger = if query.trigger_keyword.is_empty() {
                "stock"
            } else {
                query.trigger_keyword.as_str()
            };
            let return_query = if query.context_data.get("stockQuery").map(String::as_str)
                == Some(raw_query.as_str())
            {
                query
                    .context_data
                    .get("stockReturnQuery")
                    .cloned()
                    .unwrap_or_else(|| format!("{trigger} {dt}"))
            } else {
                format!("{trigger} {dt}")
            };
            let fallback = manifest_i18n_en();
            let language = translate_key(ctx, api, "detail_language", &fallback);
            let default_period = if query.context_data.get("stockQuery").map(String::as_str)
                == Some(raw_query.as_str())
            {
                query.context_data.get("stockPeriod").map(String::as_str)
            } else {
                None
            };
            let range = period_refinement(&platform, default_period);
            let selected_p = query
                .refinements
                .get("period")
                .map(String::as_str)
                .filter(|p| valid_period(p))
                .map(String::from)
                .unwrap_or_else(|| range.default_value.first().cloned().unwrap_or_default());
            let result = create_detail_result(
                ctx,
                api,
                inst,
                quote,
                &watchlist,
                Arc::clone(&self.cache),
                Arc::clone(&self.logo_cache),
                now,
                return_query,
                &language,
                raw_query,
                selected_p,
                doc_seq,
            );
            return Ok(QueryResponse::from_results(vec![result])
                .with_refinements(vec![range])
                .with_layout(QueryLayout::default().preview_width_ratio(0.0)));
        }

        let fetcher = WoxHttpFetcher { ctx, api };
        let mut failures = Vec::new();
        let instruments: Vec<Instrument> = if !text.is_empty() {
            let search_res = if let Ok(mut c) = self.cache.lock() {
                search_with_fallback(&text, MARKETS, &mut c, now, &fetcher, &mut failures)
            } else {
                Ok(crate::providers::SearchOutcome {
                    provider_id: String::new(),
                    instruments: Vec::new(),
                })
            };
            match search_res {
                Ok(out) => out.instruments,
                Err(err) => {
                    if let Ok(mut guard) = self.state.lock() {
                        guard.visible_results.clear();
                    }
                    api.log(ctx, LogLevel::Error, format!("stock query failed: {err}"));
                    return Ok(QueryResponse::from_results(vec![QueryResult::new(
                        "i18n:error_title",
                    )
                    .with_subtitle(err.chars().take(180).collect::<String>())
                    .with_icon(quote_icon(None))
                    .with_score(1)])
                    .with_refinements(vec![refinement]));
                }
            }
        } else {
            self.state
                .lock()
                .map(|g| g.watchlist.clone())
                .unwrap_or_default()
        };

        if instruments.is_empty() {
            if let Ok(mut guard) = self.state.lock() {
                guard.visible_results.clear();
            }
            let empty = if text.is_empty() {
                QueryResult::new("i18n:empty_watchlist_title")
                    .with_subtitle(labels.get("empty_watchlist_sub").cloned().unwrap_or_default())
                    .with_icon(quote_icon(None))
                    .with_score(1)
            } else {
                QueryResult::new("i18n:empty_title")
                    .with_subtitle(labels.get("empty_sub").cloned().unwrap_or_default())
                    .with_icon(quote_icon(None))
                    .with_score(1)
            };
            return Ok(QueryResponse::from_results(vec![empty]).with_refinements(vec![refinement]));
        }

        let quotes: Vec<Option<Quote>> = if !text.is_empty() {
            if let Ok(mut c) = self.cache.lock() {
                quotes_with_fallback(&instruments, &mut c, now, &fetcher, &mut failures)
            } else {
                vec![None; instruments.len()]
            }
        } else {
            // Prefer scheduled/persisted watchlist quotes on cold start; only fetch missing entries.
            let missing_instruments: Vec<Instrument> = self
                .state
                .lock()
                .map(|g| {
                    instruments
                        .iter()
                        .filter(|inst| !g.watchlist_quotes.contains_key(&instrument_key(inst)))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !missing_instruments.is_empty() {
                let fetched = if let Ok(mut c) = self.cache.lock() {
                    quotes_with_fallback(&missing_instruments, &mut c, now, &fetcher, &mut failures)
                } else {
                    vec![None; missing_instruments.len()]
                };
                let snapshot = if let Ok(mut guard) = self.state.lock() {
                    for (inst, quote) in missing_instruments.iter().zip(fetched) {
                        if let Some(q) = quote {
                            guard.watchlist_quotes.insert(instrument_key(inst), q);
                        }
                    }
                    Some(guard.watchlist_quotes.clone())
                } else {
                    None
                };
                if let Some(snap) = snapshot {
                    save_persisted_watchlist_quotes(ctx, api, &snap);
                }
            }
            self.state
                .lock()
                .map(|g| {
                    instruments
                        .iter()
                        .map(|inst| g.watchlist_quotes.get(&instrument_key(inst)).cloned())
                        .collect()
                })
                .unwrap_or_else(|_| vec![None; instruments.len()])
        };

        let ordered = order_quote_rows(&instruments, &quotes, &sort);
        let (watchlist, tail_color) = {
            let Ok(guard) = self.state.lock() else {
                return Ok(QueryResponse::default());
            };
            (guard.watchlist.clone(), guard.tail_color.clone())
        };
        let pairs: Vec<(Instrument, Option<Quote>)> = ordered
            .iter()
            .map(|r| (r.instrument.clone(), r.quote.clone()))
            .collect();
        let widths = compute_badge_widths(&pairs, &watchlist, &labels);

        let mut results = Vec::with_capacity(ordered.len());
        let mut visible = Vec::with_capacity(ordered.len());
        for (idx, row) in ordered.into_iter().enumerate() {
            let res = build_quote_result(
                ctx,
                api,
                &self.state,
                &self.cache,
                &row.instrument,
                row.quote.as_ref(),
                &watchlist,
                &platform,
                &tail_color,
                &labels,
                1000 - idx as i64,
                &raw_query,
                Some(&widths),
                now,
            );
            visible.push(VisibleRow {
                instrument: row.instrument,
                quote: row.quote,
                result: res.clone(),
            });
            results.push(res);
        }

        if let Ok(mut guard) = self.state.lock() {
            guard.visible_sort = sort.clone();
            guard.visible_results = visible;
        }
        api.log(
            ctx,
            LogLevel::Info,
            format!(
                "stock query text={} sort={sort} results={} fallbacks={}",
                if text.is_empty() { "-" } else { text.as_str() },
                results.len(),
                failures.len()
            ),
        );

        Ok(QueryResponse::from_results(results).with_refinements(vec![refinement]))
    }

    fn refresh(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: wox_plugin::RefreshOption,
    ) -> PluginResult<wox_plugin::RefreshResult> {
        widget::refresh(self, ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: wox_plugin::RunWidgetActionOption,
    ) -> PluginResult<wox_plugin::RunWidgetActionResult> {
        let query = {
            let state = self.state.lock().map_err(|e| e.to_string())?;
            widget::action_query(&state.watchlist, &option)
        };
        let success = query.is_some();
        if let Some(query) = query {
            api.change_query(ctx, query);
        }
        Ok(wox_plugin::RunWidgetActionResult { success })
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let (fallback_market, fallback_code) = request
            .identity_key
            .strip_prefix("stock:")
            .and_then(|rest| rest.split_once(':'))
            .unwrap_or(("", ""));
        let market = request
            .data
            .get("market")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_market);
        let code = request
            .data
            .get("code")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_code);
        let name = request
            .data
            .get("name")
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| request.title.clone());
        let quote_id = request.data.get("quoteId").cloned().unwrap_or_default();
        let Some(mut inst) = normalize_instrument(&RawInstrument {
            market: market.to_string(),
            code: serde_json::Value::String(code.to_string()),
            name,
            quote_id,
            ..Default::default()
        }) else {
            return Ok(None);
        };

        let colors = api.get_theme_colors(ctx);
        let (watchlist, platform, tail_color) = {
            let Ok(mut guard) = self.state.lock() else {
                return Err("stock plugin state unavailable".to_string());
            };
            if colors.text.starts_with('#') && colors.text.len() == 7 {
                guard.tail_color = colors.text;
            }
            if let Some(watched) = guard.watchlist.iter().find(|row| same_instrument(row, &inst)) {
                if inst.quote_id.is_empty() && !watched.quote_id.is_empty() {
                    inst.quote_id = watched.quote_id.clone();
                }
                if inst.name == inst.code && !watched.name.is_empty() {
                    inst.name = watched.name.clone();
                }
            }
            (
                guard.watchlist.clone(),
                guard.platform.clone(),
                guard.tail_color.clone(),
            )
        };

        let now = now_secs();
        let fetcher = WoxHttpFetcher { ctx, api };
        let mut failures = Vec::new();
        let quote = {
            let Ok(mut c) = self.cache.lock() else {
                return Err("stock cache unavailable".to_string());
            };
            quotes_with_fallback(
                std::slice::from_ref(&inst),
                &mut c,
                now,
                &fetcher,
                &mut failures,
            )
            .into_iter()
            .next()
            .flatten()
        };

        let Some(q) = quote else {
            if !failures.is_empty() {
                return Err(failures.join("; "));
            }
            return Ok(None);
        };

        if let Ok(mut guard) = self.state.lock() {
            if guard.watchlist.iter().any(|row| same_instrument(row, &inst)) {
                guard.watchlist_quotes.insert(instrument_key(&inst), q.clone());
            }
        }

        if !q.name.is_empty() {
            inst.name = q.name.clone();
        }
        let labels = load_labels(ctx, api, &self.state);
        let raw_q = format!("stock {}", inst.code);
        Ok(Some(build_quote_result(
            ctx,
            api,
            &self.state,
            &self.cache,
            &inst,
            Some(&q),
            &watchlist,
            &platform,
            &tail_color,
            &labels,
            100,
            &raw_q,
            None,
            now,
        )))
    }

    fn on_manifest_tool(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        handler: &str,
        option: wox_plugin::types::InvokePluginToolHandlerOption,
    ) -> wox_plugin::types::InvokePluginToolHandlerResult {
        let mut watchlist = self
            .state
            .lock()
            .map(|g| g.watchlist.clone())
            .unwrap_or_default();
        let state_ref = &self.state;
        let res = tools::handle_tool(
            ctx,
            api,
            handler,
            option,
            &mut watchlist,
            &self.cache,
            now_secs(),
            &|c, a, next| persist_watchlist(c, a, state_ref, next),
        );
        if let Ok(mut guard) = self.state.lock() {
            guard.watchlist = watchlist;
        }
        res
    }
}

export_wox_plugin!(StockPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detail::{build_detail_tree, detail_labels, DetailState};
    use crate::instruments::{infer_instrument, Market};
    use crate::providers::{
        parse_exchange_time, parse_tencent_quotes, parse_yahoo_chart, HttpFetcher, ProviderId,
    };

    struct MockFetcher {
        responses: HashMap<String, Result<String, String>>,
    }

    impl HttpFetcher for MockFetcher {
        fn get_text(&self, url: &str) -> Result<String, String> {
            for (needle, resp) in &self.responses {
                if url.contains(needle) {
                    return resp.clone();
                }
            }
            Err(format!("unexpected url: {url}"))
        }
    }

    #[test]
    fn manifest_is_valid_wasm_plugin_json() {
        let raw: serde_json::Value =
            serde_json::from_str(include_str!("../plugin.json")).expect("valid plugin.json");
        assert_eq!(raw["Runtime"], "WASM");
        assert_eq!(raw["Entry"], "wox_plugin_stock.wasm");
        assert_eq!(raw["Lifecycle"]["Mode"], "scheduled");
        assert!(raw["Lifecycle"].get("Handler").is_none());
        assert_eq!(raw["MinWoxVersion"], "2.5.5");
        assert!(raw["Features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["Name"] == "unifiedRefresh"));
        assert_eq!(raw["Lifecycle"]["IntervalSeconds"], 60);
        let tools = raw["PluginTools"].as_array().expect("PluginTools array");
        assert_eq!(tools.len(), 5);
        let net = raw["Permissions"]["Network"].as_array().unwrap();
        assert_eq!(net.len(), 5);
        for host in [
            "smartbox.gtimg.cn",
            "qt.gtimg.cn",
            "query1.finance.yahoo.com",
            "financialmodelingprep.com",
        ] {
            assert!(net.iter().any(|v| v.as_str() == Some(host)));
        }
        assert!(net.iter().any(|v| v.as_str() == Some("data-api.binance.vision")));
        assert!(!net.iter().any(|v| v.as_str() == Some("www.okx.com")));
        for lang in ["en_US", "zh_CN"] {
            assert!(raw["I18n"][lang]["market_crypto"].as_str().is_some());
            assert!(raw["I18n"][lang]["source_binance"].as_str().is_some());
            assert!(raw["I18n"][lang]["source_okx"].is_null());
        }
    }

    #[test]
    fn compact_position_sort_preserves_values_and_search_terms() {
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../plugin.json")).unwrap();
        for locale in ["en_US", "zh_CN"] {
            let labels: HashMap<String, String> =
                serde_json::from_value(manifest["I18n"][locale].clone()).unwrap();
            let sort = build_sort_refinement("darwin", &labels, true);
            assert_eq!(sort.hotkey, "cmd+s");
            assert_eq!(sort.options.len(), 7);
            for (option, key) in sort.options[3..].iter().zip(POSITION_SORT_KEYS) {
                assert_eq!(option.value, *key);
                assert!(option
                    .title
                    .ends_with(if key.ends_with("_asc") { '↑' } else { '↓' }));
                assert_eq!(option.keywords, [labels[&format!("sort_{key}")].clone()]);
            }
            let search = build_sort_refinement("windows", &labels, false);
            assert_eq!(search.options.len(), 3);
            assert_eq!(search.hotkey, "ctrl+s");
        }
    }

    #[test]
    fn instrument_normalization_and_search_hits() {
        assert_eq!(infer_instrument("600519").unwrap().quote_id, "1.600519");
        assert_eq!(infer_instrument("300750").unwrap().quote_id, "0.300750");
        assert_eq!(infer_instrument("700").unwrap().code, "00700");
        assert_eq!(infer_instrument("aapl").unwrap().code, "AAPL");

        let old = normalize_watchlist(
            r#"[{"market":"us","code":"AAPL","quoteId":"105.AAPL","avgCost":"100","shares":"5"}]"#,
        );
        assert!(same_instrument(&old[0], &infer_instrument("AAPL").unwrap()));
        assert_eq!(instrument_key(&old[0]), "105.AAPL");
        assert_eq!(old[0].avg_cost, "100");
        assert_eq!(old[0].shares, "5");
    }

    #[test]
    fn unreadable_provider_keeps_other_cached_quotes() {
        let q = parse_tencent_quotes(r#"v_hk00700="100~Tencent~00700.HK~300";"#)
            .pop()
            .unwrap();
        let mut retired = serde_json::to_value(&q).unwrap();
        retired["provider_id"] = json!("retired");
        let mixed = json!({"valid": q, "old": retired}).to_string();
        let decoded = decode_quote_cache(&mixed);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded["valid"].price, 300.0);
    }

    #[test]
    fn providers_parse_tencent_and_yahoo() {
        let tx = r#"v_hk00700="100~腾讯控股~00700.HK~388.40~385.00~386.00~123456~~~~~~~~~~~~~~~~~~~~~~~~2025/04/01 16:08:00~3.40~0.88~390.00~384.00~~~~~~~";"#;
        let tq = parse_tencent_quotes(tx);
        assert_eq!(tq.len(), 1);
        assert_eq!(tq[0].currency, "HKD");
        assert!((tq[0].price - 388.40).abs() < 1e-6);
        assert_eq!(parse_exchange_time("20250401153000", "sh600519"), 1743492600);

        let yh = r#"{"chart":{"result":[{"meta":{"symbol":"AAPL","regularMarketPrice":210.25,"chartPreviousClose":208.0,"regularMarketChangePercent":1.08,"currency":"USD","regularMarketTime":1711954800}}]}}"#;
        let yq = parse_yahoo_chart(yh, "AAPL", 1711954800).unwrap();
        assert_eq!(yq.code, "AAPL");
        assert!((yq.price - 210.25).abs() < 1e-6);
    }

    #[test]
    fn mainland_quote_and_badge_presentation_work() {
        let mut responses = HashMap::new();
        responses.insert(
            "qt.gtimg.cn".into(),
            Ok(r#"v_sh600519="1~贵州茅台~600519~1650.00~1640.00~1642.00~10000~~~~~~~~~~~~~~~~~~~~~~~~20250401150000~10.00~0.61~1660.00~1635.00~~~~~~~";"#.into()),
        );
        let fetcher = MockFetcher { responses };
        let inst = Instrument {
            market: Market::A,
            code: "600519".into(),
            name: "贵州茅台".into(),
            quote_id: "1.600519".into(),
            avg_cost: "1500".into(),
            shares: "100".into(),
        };
        let mut cache = TtlCache::new(60);
        let mut failures = Vec::new();
        let out = quotes_with_fallback(
            std::slice::from_ref(&inst),
            &mut cache,
            1743492700,
            &fetcher,
            &mut failures,
        );
        let q = out[0].as_ref().expect("Tencent quote");
        assert_eq!(q.provider_id, ProviderId::Tencent);
        assert!(failures.is_empty());

        let labels = manifest_i18n_en();
        let badges = quote_badges(Some(&inst), Some(q), &labels);
        assert_eq!(badges[0].text, "100@¥1500");
        assert!(badges[1].text.contains("+¥15,000.00 (+10.00%)"));
        let svg = badge_svg(&badges[3].text, badges[3].change, 64.0, "#E5E7EB", None);
        assert!(svg.markup.contains("#027A48"));

        let render = |widths| {
            build_quote_result(
                &Context::new("s", "q"),
                &WoxApi,
                &Arc::new(Mutex::new(SharedState::default())),
                &Arc::new(Mutex::new(TtlCache::new(60))),
                &inst,
                Some(q),
                std::slice::from_ref(&inst),
                "darwin",
                "#E5E7EB",
                &labels,
                0,
                "stock",
                widths,
                1743492700,
            )
        };
        let normal = render(None);
        assert!(!normal.sub_title.contains("100@"));
        let dense = render(Some(&[91.0, 169.0, 67.0, 56.0, 96.0]));
        assert!(dense.sub_title.starts_with("600519 · 100@¥1500 · "));
        assert_eq!(dense.tails.len(), 4);
        assert_eq!(dense.identity_key, normal.identity_key);

        let tree = build_detail_tree(
            &inst,
            Some(q),
            &DetailState {
                period: "year".into(),
                avg_cost: Some(1500.0),
                history: None,
                loading: true,
                error: false,
                logo: None,
                visible: true,
            },
            detail_labels("zh_CN"),
        );
        assert_eq!(tree["version"], 1);
    }

    #[test]
    fn quote_and_extended_session_round_trip_serde() {
        let mut map = HashMap::new();
        map.insert(
            "us:TSLA".to_string(),
            Quote {
                provider_id: ProviderId::Yahoo,
                symbol: "TSLA".into(),
                market: Market::Us,
                quote_id: String::new(),
                code: "TSLA".into(),
                name: "Tesla, Inc.".into(),
                price: 424.59,
                change: Some(12.34),
                change_percent: Some(2.99),
                currency: "USD".into(),
                time: 1711954800,
                page_url: "https://finance.yahoo.com/quote/TSLA".into(),
                extended: Some(crate::providers::ExtendedSession {
                    session: "post".into(),
                    price: 425.10,
                    change: Some(0.51),
                    change_percent: Some(0.12),
                }),
            },
        );
        let encoded = serde_json::to_string(&map).expect("serialize quote map");
        let decoded: HashMap<String, Quote> =
            serde_json::from_str(&encoded).expect("deserialize quote map");
        let q = decoded.get("us:TSLA").expect("decoded TSLA");
        assert_eq!(q.price, 424.59);
        assert_eq!(q.extended.as_ref().unwrap().session, "post");
    }

    #[test]
    fn crypto_normalization_and_provider_symbols() {
        let cases = [
            ("BTC", "BTC"),
            ("btc", "BTC"),
            ("BTC-USD", "BTC"),
            ("BTC/USDT", "BTC"),
            ("BTCUSDT", "BTC"),
            ("USDT", "USDT"),
        ];
        for (input, expected) in cases {
            let inst = normalize_instrument(&RawInstrument {
                market: "crypto".into(),
                code: serde_json::Value::String(input.into()),
                ..Default::default()
            })
            .expect("valid crypto instrument");
            assert_eq!(inst.code, expected, "input={input}");
        }
        assert!(normalize_instrument(&RawInstrument {
            market: "crypto".into(),
            code: serde_json::Value::String("600519".into()),
            ..Default::default()
        })
        .is_none());

        let btc = Instrument {
            market: Market::Crypto,
            code: "BTC".into(),
            name: "Bitcoin".into(),
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        };
        assert_eq!(ProviderId::Binance.symbol_for(&btc), "BTCUSDT");
        assert_eq!(ProviderId::Yahoo.symbol_for(&btc), "BTC-USD");

        let usdt = Instrument {
            market: Market::Crypto,
            code: "USDT".into(),
            name: "Tether".into(),
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        };
        assert_eq!(ProviderId::Binance.symbol_for(&usdt), "");
        assert_eq!(ProviderId::Yahoo.symbol_for(&usdt), "USDT-USD");
    }

    #[test]
    fn crypto_search_catalog_and_yahoo_disambiguation() {
        let mut responses = HashMap::new();
        responses.insert("smartbox.gtimg.cn".into(), Ok(r#"v_hint="N";"#.into()));
        responses.insert(
            "query1.finance.yahoo.com/v1/finance/search?q=BONK".into(),
            Ok(r#"{"quotes":[{"quoteType":"CRYPTOCURRENCY","symbol":"BONK-USD","shortname":"Bonk USD"},{"quoteType":"CRYPTOCURRENCY","symbol":"BONK30674-USD","shortname":"Bonk on Base USD"},{"quoteType":"CRYPTOCURRENCY","symbol":"BABYBONK28801-USD","shortname":"Baby Bonk USD"}]}"#.into()),
        );
        responses.insert(
            "query1.finance.yahoo.com/v1/finance/search?q=AAPL".into(),
            Ok(r#"{"quotes":[{"quoteType":"EQUITY","symbol":"AAPL","shortname":"Apple Inc."}]}"#.into()),
        );
        let fetcher = MockFetcher { responses };
        let mut cache = TtlCache::new(60);
        let mut failures = Vec::new();

        // An exact local crypto symbol takes priority over stock suggestions.
        let btc_res = search_with_fallback("BTC", MARKETS, &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert!(!btc_res.instruments.is_empty());
        assert_eq!(btc_res.instruments[0].market, Market::Crypto);
        assert_eq!(btc_res.instruments[0].code, "BTC");
        assert_eq!(btc_res.instruments[0].name, "Bitcoin");

        // "比特币" resolves from catalog without calling Yahoo.
        let zh_res = search_with_fallback("比特币", MARKETS, &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert_eq!(zh_res.instruments.len(), 1);
        assert_eq!(zh_res.instruments[0].market, Market::Crypto);
        assert_eq!(zh_res.instruments[0].code, "BTC");

        // "BONK" hits Yahoo CRYPTOCURRENCY and filters out spam copycats.
        let bonk_res = search_with_fallback("BONK", &[Market::Crypto], &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert_eq!(bonk_res.instruments.len(), 1);
        assert_eq!(bonk_res.instruments[0].code, "BONK");
        assert_eq!(bonk_res.instruments[0].name, "Bonk");

        // "PEPE" resolves to PEPE with CMC quote_id for Yahoo and clean symbols for Binance/OKX.
        let pepe_res = search_with_fallback("PEPE", &[Market::Crypto], &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert_eq!(pepe_res.instruments.len(), 1);
        let pepe = &pepe_res.instruments[0];
        assert_eq!(pepe.code, "PEPE");
        assert_eq!(pepe.quote_id, "PEPE24478-USD");
        assert_eq!(ProviderId::Binance.symbol_for(pepe), "PEPEUSDT");
        assert_eq!(ProviderId::Yahoo.symbol_for(pepe), "PEPE24478-USD");

        // "BTCUSDT" resolves to Crypto BTC.
        let pair_res = search_with_fallback("BTCUSDT", MARKETS, &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert_eq!(pair_res.instruments.len(), 1);
        assert_eq!(pair_res.instruments[0].market, Market::Crypto);
        assert_eq!(pair_res.instruments[0].code, "BTC");

        // "AAPL" returns US AAPL without crypto pollution.
        let aapl_res = search_with_fallback("AAPL", MARKETS, &mut cache, 100, &fetcher, &mut failures).unwrap();
        assert_eq!(aapl_res.instruments.len(), 1);
        assert_eq!(aapl_res.instruments[0].market, Market::Us);
        assert_eq!(aapl_res.instruments[0].code, "AAPL");
    }

    #[test]
    fn crypto_quote_parsers_and_fallback_chain() {
        use crate::providers::parse_binance_ticker;

        let bn_btc = parse_binance_ticker(
            r#"{"symbol":"BTCUSDT","lastPrice":"50706.16","priceChange":"4263.02","priceChangePercent":"9.179","closeTime":1796832988013}"#,
        )
        .unwrap();
        assert_eq!(bn_btc.provider_id, ProviderId::Binance);
        assert!((bn_btc.price - 50706.16).abs() < 1e-6);
        assert_eq!(bn_btc.time, 1796832988);

        let bn_pepe = parse_binance_ticker(
            r#"{"symbol":"PEPEUSDT","lastPrice":"0.00000370","priceChange":"0.00000010","priceChangePercent":"2.778","closeTime":1796833077076}"#,
        )
        .unwrap();
        assert!((bn_pepe.price - 0.0000037).abs() < 1e-12);

        // Fallback: Binance fails -> Yahoo succeeds; USDT skips Binance -> Yahoo succeeds.
        let mut responses = HashMap::new();
        responses.insert("data-api.binance.vision".into(), Err("timeout".into()));
        responses.insert(
            "query1.finance.yahoo.com/v8/finance/chart/BTC-USD".into(),
            Ok(r#"{"chart":{"result":[{"meta":{"symbol":"BTC-USD","instrumentType":"CRYPTOCURRENCY","shortName":"Bitcoin USD","regularMarketPrice":50671.3,"fulldayChange":4429.98,"regularMarketChangePercent":9.58,"currency":"USD","regularMarketTime":1796832981}}]}}"#.into()),
        );
        responses.insert(
            "query1.finance.yahoo.com/v8/finance/chart/USDT-USD".into(),
            Ok(r#"{"chart":{"result":[{"meta":{"symbol":"USDT-USD","instrumentType":"CRYPTOCURRENCY","shortName":"Tether USDt USD","regularMarketPrice":1.0,"fulldayChange":0.0001,"regularMarketChangePercent":0.01,"currency":"USD","regularMarketTime":1796832981}}]}}"#.into()),
        );
        let fetcher = MockFetcher { responses };
        let btc = Instrument {
            market: Market::Crypto,
            code: "BTC".into(),
            name: "Bitcoin".into(),
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        };
        let usdt = Instrument {
            market: Market::Crypto,
            code: "USDT".into(),
            name: "Tether".into(),
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        };
        let mut cache = TtlCache::new(60);
        let mut failures = Vec::new();
        let out = quotes_with_fallback(&[btc, usdt], &mut cache, 1796833000, &fetcher, &mut failures);
        assert_eq!(out[0].as_ref().unwrap().provider_id, ProviderId::Yahoo);
        assert_eq!(out[0].as_ref().unwrap().name, "Bitcoin");
        assert!((out[0].as_ref().unwrap().price - 50671.3).abs() < 1e-6);
        assert_eq!(out[1].as_ref().unwrap().provider_id, ProviderId::Yahoo);
        assert!((out[1].as_ref().unwrap().price - 1.0).abs() < 1e-6);
    }

    #[test]
    fn crypto_history_and_sub_dollar_formatting() {
        use crate::history::get_history;

        let btc = Instrument {
            market: Market::Crypto,
            code: "BTC".into(),
            name: "Bitcoin".into(),
            quote_id: String::new(),
            avg_cost: String::new(),
            shares: String::new(),
        };
        let mut responses = HashMap::new();
        responses.insert(
            "data-api.binance.vision/api/v3/klines".into(),
            Ok(r#"[[1796601600000,"46428.48","48766.96","45867.57","47428.06"],[1796688000000,"47427.88","48168.00","46191.05","47328.08"]]"#.into()),
        );
        let fetcher = MockFetcher { responses };
        let hist = get_history(&btc, "year", &fetcher).unwrap();
        assert_eq!(hist.points.len(), 2);
        assert_eq!(hist.points[0].time, 1796601600);
        assert!((hist.points[0].price - 47428.06).abs() < 1e-6);

        // Fallback to Yahoo chart when Binance fails.
        let mut fallback_responses = HashMap::new();
        fallback_responses.insert("data-api.binance.vision".into(), Err("blocked".into()));
        fallback_responses.insert(
            "query1.finance.yahoo.com/v8/finance/chart/BTC-USD".into(),
            Ok(r#"{"chart":{"result":[{"meta":{"exchangeTimezoneName":"UTC"},"timestamp":[1796601600,1796688000],"indicators":{"quote":[{"close":[47428.06,47328.08]}]}}]}}"#.into()),
        );
        let fallback_fetcher = MockFetcher {
            responses: fallback_responses,
        };
        let hist_fb = get_history(&btc, "year", &fallback_fetcher).unwrap();
        assert_eq!(hist_fb.points.len(), 2);

        assert_eq!(format_price(Some(50706.16)), "50706.16");
        assert_eq!(format_price(Some(0.6072)), "0.6072");
        assert_eq!(format_price(Some(0.0000037)), "0.00000370");
    }

    #[test]
    fn detail_cost_label_renders_on_dashed_line() {
        use crate::history::{HistoryPoint, HistorySeries};

        let inst = Instrument {
            market: Market::Us,
            code: "AMD".into(),
            name: "Advanced Micro Devices, Inc.".into(),
            quote_id: String::new(),
            avg_cost: "112.78".into(),
            shares: "10".into(),
        };
        let hist = HistorySeries {
            points: vec![
                HistoryPoint { time: 1760000000, price: 200.0 },
                HistoryPoint { time: 1770000000, price: 450.0 },
            ],
            timezone: "America/New_York".into(),
        };

        // Cost below series low -> label placed above dashed line (justifyContent: "end").
        let tree_low = build_detail_tree(
            &inst,
            None,
            &DetailState {
                period: "year".into(),
                avg_cost: Some(112.78),
                history: Some(hist.clone()),
                loading: false,
                error: false,
                logo: None,
                visible: true,
            },
            detail_labels("en_US"),
        );
        let chart_low = &tree_low["root"]["children"][1];
        let marker_low = &chart_low["children"][0]["children"][0]["children"][0]["children"][2];
        assert_eq!(marker_low["children"][0]["props"]["style"]["justifyContent"], "end");
        assert_eq!(
            marker_low["children"][0]["children"][0]["children"][0]["props"]["text"],
            "Cost $112.78"
        );
        let time_axis_low = chart_low["children"][1].to_string();
        assert!(!time_axis_low.contains("Cost $112.78"));

        // Cost above series high -> label placed below dashed line (justifyContent: "start").
        let tree_high = build_detail_tree(
            &inst,
            None,
            &DetailState {
                period: "year".into(),
                avg_cost: Some(600.0),
                history: Some(hist),
                loading: false,
                error: false,
                logo: None,
                visible: true,
            },
            detail_labels("en_US"),
        );
        let marker_high =
            &tree_high["root"]["children"][1]["children"][0]["children"][0]["children"][0]["children"][2];
        assert_eq!(marker_high["children"][1]["props"]["style"]["justifyContent"], "start");
        assert_eq!(
            marker_high["children"][1]["children"][0]["children"][0]["props"]["text"],
            "Cost $600"
        );
    }
}
