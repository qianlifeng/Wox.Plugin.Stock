use crate::history::{find_period, get_history, HistorySeries, DEFAULT_PERIOD, PERIODS};
use crate::instruments::{same_instrument, Instrument};
use crate::presentation::{
    format_date_label, format_price, logo_icon, price_decimals, price_symbol, primary_hotkey,
    quote_icon,
};
use crate::providers::{currency_for_market, quotes_with_fallback, Quote, TtlCache, WoxHttpFetcher};
use base64::Engine as _;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wox_plugin::types::{
    HttpFetchOption, PlainQuery, QueryRefinement, QueryRefinementOption, QueryResult,
    UpdatableResult, WoxImage, WoxImageType, WoxPreview, WoxViewPreviewEvent,
};
use wox_plugin::{Context, WoxApi};

const PNG_SIGNATURE: &[u8] = &[137, 80, 78, 71, 13, 10, 26, 10];
const MAX_LOGO_BYTES: usize = 512 * 1024;
const Y_AXIS_WIDTH: f64 = 100.0;
const GRID_LINES: usize = 8;
const TICK_HEIGHT: f64 = 16.0;

#[derive(Clone, Copy)]
pub struct DetailLabels {
    pub price: &'static str,
    pub cost: &'static str,
    pub error: &'static str,
    pub missing: &'static str,
}

pub fn detail_labels(language: &str) -> DetailLabels {
    if language == "zh_CN" {
        DetailLabels {
            price: "价格",
            cost: "成本",
            error: "走势暂不可用，请选择周期重试。",
            missing: "暂无报价",
        }
    } else {
        DetailLabels {
            price: "Price",
            cost: "Cost",
            error: "History unavailable. Select a period to retry.",
            missing: "Quote unavailable",
        }
    }
}

pub fn valid_period(value: &str) -> bool {
    find_period(value).is_some()
}

pub fn period_refinement(platform: &str, default_period: Option<&str>) -> QueryRefinement {
    let default_val = default_period
        .filter(|p| valid_period(p))
        .unwrap_or(DEFAULT_PERIOD.key)
        .to_string();
    let options = PERIODS
        .iter()
        .map(|p| QueryRefinementOption::new(p.key, p.label))
        .collect();
    QueryRefinement::single_select("period", "i18n:chart_period", options)
        .with_hotkey(primary_hotkey(platform, "t"))
        .with_default_value(vec![default_val])
        .with_persist(false)
}

fn text_node(value: impl Into<String>, style: Value) -> Value {
    json!({
        "type": "text",
        "props": {
            "text": value.into(),
            "style": style,
        }
    })
}

fn row_node(children: Vec<Value>, style: Value) -> Value {
    json!({
        "type": "row",
        "props": { "style": style },
        "children": children,
    })
}

fn col_node(children: Vec<Value>, style: Value) -> Value {
    json!({
        "type": "column",
        "props": { "style": style },
        "children": children,
    })
}

fn fmt_num_digits(value: Option<f64>, signed: bool, digits: usize) -> String {
    match value {
        Some(v) if v.is_finite() => {
            if signed && v > 0.0 {
                format!("+{v:.digits$}")
            } else {
                format!("{v:.digits$}")
            }
        }
        _ => "—".to_string(),
    }
}

fn fmt_num(value: Option<f64>, signed: bool) -> String {
    fmt_num_digits(value, signed, 2)
}

fn price_axis(low: f64, high: f64, suffix: &str) -> Value {
    let digits = price_decimals(high.abs().max(low.abs()));
    let ticks: Vec<f64> = if (high - low).abs() < f64::EPSILON {
        vec![high]
    } else {
        (0..GRID_LINES)
            .map(|i| high - (high - low) * (i as f64 / (GRID_LINES - 1) as f64))
            .collect()
    };
    let justify = if ticks.len() == 1 {
        "center"
    } else {
        "space-between"
    };
    let labels = ticks
        .into_iter()
        .map(|price| {
            row_node(
                vec![text_node(
                    format!("{}{suffix}", fmt_num_digits(Some(price), false, digits)),
                    json!({
                        "fontSize": 12,
                        "lineHeight": TICK_HEIGHT,
                        "maxLines": 1,
                        "color": "$textSecondary"
                    }),
                )],
                json!({ "justifyContent": "end" }),
            )
        })
        .collect();
    col_node(
        labels,
        json!({
            "width": Y_AXIS_WIDTH,
            "padding": { "vertical": 2 },
            "alignItems": "stretch",
            "justifyContent": justify
        }),
    )
}

fn cost_plot(mut plot: Value, low: f64, high: f64, cost: f64, cost_legend: &str) -> (Value, f64, f64) {
    let mut band_low = low;
    let mut band_high = high;
    if (low - high).abs() < f64::EPSILON && (cost - low).abs() > f64::EPSILON {
        let padding = (low / 2.0).min((cost - low).abs() / 8.0);
        band_low -= padding;
        band_high += padding;
    }
    let axis_low = band_low.min(cost);
    let axis_high = band_high.max(cost);
    let span = axis_high - axis_low;
    let layer = json!({ "left": 2, "right": 2, "top": 2, "bottom": 2, "alignItems": "stretch" });
    let spacer = |flex: f64| json!({ "type": "spacer", "props": { "style": { "flex": flex } } });

    let mut series = Vec::new();
    if axis_high > band_high && span > 0.0 {
        series.push(spacer((axis_high - band_high) / span));
    }
    let plot_flex = if span > 0.0 {
        (band_high - band_low) / span
    } else {
        1.0
    };
    plot["props"]["style"]["flex"] = json!(plot_flex);
    plot["props"]["chart"]["showGrid"] = json!(false);
    plot["props"]["chart"]["plotPadding"] = json!(0);
    series.push(plot);
    if band_low > axis_low && span > 0.0 {
        series.push(spacer((band_low - axis_low) / span));
    }

    let cost_fraction = if span > 0.0 {
        (axis_high - cost) / span
    } else {
        0.5
    };
    let mut marker = Vec::new();
    let dashes: Vec<Value> = (0..24)
        .map(|_| row_node(vec![], json!({ "flex": 1, "height": 2, "backgroundColor": "$warning" })))
        .collect();
    let dash_row = row_node(dashes, json!({ "gap": 3 }));

    if cost_legend.is_empty() {
        if cost_fraction > 0.0 {
            marker.push(spacer(cost_fraction));
        }
        marker.push(dash_row);
        if cost_fraction < 1.0 {
            marker.push(spacer(1.0 - cost_fraction));
        }
    } else {
        let label_row = row_node(
            vec![text_node(
                cost_legend,
                json!({ "color": "$warning", "fontSize": 12, "maxLines": 1 }),
            )],
            json!({ "justifyContent": "end", "padding": { "right": 4 } }),
        );
        if cost_fraction >= 0.12 {
            marker.push(col_node(
                vec![label_row],
                json!({
                    "flex": cost_fraction,
                    "alignItems": "stretch",
                    "justifyContent": "end",
                    "padding": { "bottom": 4 }
                }),
            ));
            marker.push(dash_row);
            if cost_fraction < 1.0 {
                marker.push(spacer(1.0 - cost_fraction));
            }
        } else {
            if cost_fraction > 0.0 {
                marker.push(spacer(cost_fraction));
            }
            marker.push(dash_row);
            marker.push(col_node(
                vec![label_row],
                json!({
                    "flex": 1.0 - cost_fraction,
                    "alignItems": "stretch",
                    "justifyContent": "start",
                    "padding": { "top": 4 }
                }),
            ));
        }
    }
    let grid: Vec<Value> = (0..GRID_LINES)
        .map(|_| row_node(vec![], json!({ "height": 1, "backgroundColor": "$border" })))
        .collect();

    let view = json!({
        "type": "stack",
        "props": { "style": { "flex": 1 } },
        "children": [
            col_node(grid, json!({ "left": 2, "right": 2, "top": 2, "bottom": 2, "alignItems": "stretch", "justifyContent": "space-between" })),
            col_node(series, layer.clone()),
            col_node(marker, layer),
        ]
    });
    (view, axis_low, axis_high)
}

fn time_axis(labels: &[String]) -> Value {
    let len = labels.len();
    let mut ticks: Vec<(usize, &str)> = if len < 2 {
        vec![(0, "center")]
    } else {
        vec![(0, "start"), (len - 1, "end")]
    };
    if len > 2 {
        ticks.insert(1, ((len - 1 + 1) / 2, "center"));
    }
    let cells: Vec<Value> = ticks
        .into_iter()
        .map(|(idx, justify)| {
            let val = labels.get(idx).cloned().unwrap_or_default();
            row_node(
                vec![text_node(
                    val,
                    json!({ "fontSize": 12, "color": "$textSecondary", "maxLines": 1 }),
                )],
                json!({ "flex": 1, "justifyContent": justify, "overflow": "hidden" }),
            )
        })
        .collect();
    row_node(
        cells,
        json!({ "gap": 4, "padding": { "left": 2, "right": Y_AXIS_WIDTH + 2.0 } }),
    )
}

pub struct DetailState {
    pub period: String,
    pub avg_cost: Option<f64>,
    pub history: Option<HistorySeries>,
    pub loading: bool,
    pub error: bool,
    pub logo: Option<WoxImage>,
    pub visible: bool,
}

pub fn build_detail_tree(
    instrument: &Instrument,
    quote: Option<&Quote>,
    state: &DetailState,
    t: DetailLabels,
) -> Value {
    let chg = quote.and_then(|q| q.change).unwrap_or(0.0);
    let color = if chg > 0.0 {
        "$success"
    } else if chg < 0.0 {
        "$error"
    } else {
        "$text"
    };
    let icon = quote_icon(quote.and_then(|q| q.change));
    let image = match state.logo.as_ref().unwrap_or(&icon) {
        img => json!({
            "imageType": match img.image_type {
                WoxImageType::Base64 => "base64",
                WoxImageType::Url => "url",
                WoxImageType::Svg => "svg",
                _ => "svg",
            },
            "imageData": img.image_data,
        }),
    };
    let period_items: Vec<Value> = PERIODS
        .iter()
        .map(|p| json!({ "value": p.key, "label": p.label }))
        .collect();
    let tabs = json!({
        "type": "tabs",
        "key": "period",
        "props": {
            "value": state.period,
            "items": period_items,
            "style": { "flex": 1 },
            "onChange": { "$handler": "period" }
        }
    });
    let display_name = quote
        .map(|q| q.name.as_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(&instrument.name);
    let identity = row_node(
        vec![
            json!({ "type": "image", "props": { "source": image, "style": { "width": 42, "height": 42 } } }),
            col_node(
                vec![
                    text_node(
                        display_name,
                        json!({ "fontSize": 20, "fontWeight": "semibold", "maxLines": 2 }),
                    ),
                    text_node(
                        format!("{} · {}", instrument.code, instrument.market.as_str().to_ascii_uppercase()),
                        json!({ "color": "$textSecondary", "fontSize": 12 }),
                    ),
                ],
                json!({ "flex": 1, "gap": 5 }),
            ),
        ],
        json!({ "flex": 1, "gap": 10, "alignItems": "center" }),
    );
    let period_control = row_node(
        vec![tabs],
        json!({ "width": 220, "padding": 2, "borderColor": "$border", "borderWidth": 1, "borderRadius": 9 }),
    );
    let price_title = match quote {
        Some(q) => format!("{} {}", format_price(Some(q.price)), q.currency),
        None => t.missing.to_string(),
    };
    let price_sub = match quote {
        Some(q) => format!(
            "{} ({}%)",
            fmt_num_digits(q.change, true, price_decimals(q.price)),
            fmt_num(q.change_percent, true)
        ),
        None => String::new(),
    };
    let price = col_node(
        vec![
            text_node(price_title, json!({ "fontSize": 22, "fontWeight": "semibold" })),
            text_node(price_sub, json!({ "color": color, "fontSize": 13 })),
        ],
        json!({ "gap": 4, "alignItems": "end" }),
    );
    let header = row_node(
        vec![
            identity,
            row_node(vec![period_control], json!({ "flex": 1, "justifyContent": "center" })),
            row_node(vec![price], json!({ "flex": 1, "justifyContent": "end" })),
        ],
        json!({ "gap": 8, "alignItems": "center" }),
    );

    let chart = if state.loading || state.error || state.history.is_none() {
        let inner = if state.loading {
            json!({ "type": "loading", "props": { "style": { "width": 32, "height": 32 } } })
        } else {
            text_node(t.error, json!({ "color": "$textSecondary" }))
        };
        col_node(
            vec![row_node(vec![inner], json!({ "justifyContent": "center" }))],
            json!({ "flex": 1, "justifyContent": "center", "alignItems": "stretch" }),
        )
    } else {
        let hist = state.history.as_ref().unwrap();
        let point_labels: Vec<String> = hist
            .points
            .iter()
            .map(|pt| format_date_label(pt.time, &hist.timezone, &state.period))
            .collect();
        let values: Vec<f64> = hist.points.iter().map(|pt| pt.price).collect();
        let suffix = quote
            .map(|q| q.currency.as_str())
            .filter(|c| !c.is_empty())
            .map(|c| format!(" {c}"))
            .unwrap_or_default();
        let plot = json!({
            "type": "line-chart",
            "key": "chart",
            "props": {
                "label": t.price,
                "values": values,
                "pointLabels": point_labels,
                "style": { "flex": 1, "color": color },
                "chart": {
                    "showGrid": true,
                    "gridLines": GRID_LINES,
                    "showXAxis": false,
                    "yAxis": "none",
                    "fill": true,
                    "tooltipPosition": "floating",
                    "valueSuffix": suffix
                }
            }
        });
        let low = values.iter().copied().fold(f64::INFINITY, f64::min);
        let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let currency = quote
            .map(|q| q.currency.as_str())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| currency_for_market(instrument.market));
        let cost_legend = match state.avg_cost {
            Some(cost) if cost > 0.0 => format!("{} {}{}", t.cost, price_symbol(currency), cost),
            _ => String::new(),
        };
        let (view, axis_low, axis_high) = match state.avg_cost {
            Some(cost) if cost > 0.0 => cost_plot(plot, low, high, cost, &cost_legend),
            _ => (plot, low, high),
        };
        col_node(
            vec![
                row_node(
                    vec![
                        col_node(
                            vec![view],
                            json!({ "flex": 1, "padding": { "vertical": TICK_HEIGHT / 2.0 }, "alignItems": "stretch" }),
                        ),
                        price_axis(axis_low, axis_high, &suffix),
                    ],
                    json!({ "flex": 1, "alignItems": "stretch" }),
                ),
                time_axis(&point_labels),
            ],
            json!({ "flex": 1, "gap": 2, "alignItems": "stretch" }),
        )
    };

    let content = col_node(
        vec![header, chart],
        json!({ "padding": 20, "gap": 18, "alignItems": "stretch" }),
    );
    json!({ "version": 1, "root": content })
}

fn fetch_png_logo(ctx: &Context, api: &WoxApi, instrument: &Instrument) -> Option<WoxImage> {
    let icon = logo_icon(instrument)?;
    let res = api.http_fetch(
        ctx,
        HttpFetchOption::new(icon.image_data)
            .method("GET")
            .timeout_ms(4000)
            .response_binary(true),
    );
    if !res.success || res.status_code >= 400 || res.body_base64.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(res.body_base64.as_bytes())
        .ok()?;
    if bytes.len() < PNG_SIGNATURE.len()
        || bytes.len() > MAX_LOGO_BYTES
        || &bytes[..PNG_SIGNATURE.len()] != PNG_SIGNATURE
    {
        return None;
    }
    Some(WoxImage {
        image_type: WoxImageType::Base64,
        image_data: format!("data:image/png;base64,{}", res.body_base64),
    })
}

pub fn create_detail_result(
    ctx: &Context,
    api: &WoxApi,
    instrument: Instrument,
    initial_quote: Option<Quote>,
    watchlist: &[Instrument],
    cache: Arc<Mutex<TtlCache>>,
    logo_cache: Arc<Mutex<HashMap<String, WoxImage>>>,
    now_secs: u64,
    return_query: String,
    language: &str,
    detail_query: String,
    period: String,
    doc_seq: u64,
) -> QueryResult {
    let t = detail_labels(language);
    let doc_id = format!("stock-detail-{doc_seq}");
    let result_id = format!("detail:{}:{}:{doc_id}", instrument.market.as_str(), instrument.code);
    let key = format!("{}:{}", instrument.market.as_str(), instrument.code);
    let hist_cache_key = format!("history:{key}:{period}");
    let cached_hist = cache
        .lock()
        .ok()
        .and_then(|mut c| c.get_history(&hist_cache_key, now_secs));
    let avg_cost = watchlist
        .iter()
        .find(|item| same_instrument(item, &instrument))
        .and_then(|item| item.avg_cost.parse::<f64>().ok())
        .filter(|v| *v > 0.0);
    let cached_logo = logo_cache.lock().ok().and_then(|m| m.get(&key).cloned());
    let state = Arc::new(Mutex::new(DetailState {
        period: period.clone(),
        avg_cost,
        history: cached_hist.clone(),
        loading: cached_hist.is_none(),
        error: false,
        logo: cached_logo,
        visible: false,
    }));

    let initial_tree = {
        let guard = state.lock().unwrap();
        build_detail_tree(&instrument, initial_quote.as_ref(), &guard, t)
    };

    let inst_ev = instrument.clone();
    let quote_ev = Arc::new(Mutex::new(initial_quote.clone()));
    let state_ev = Arc::clone(&state);
    let cache_ev = Arc::clone(&cache);
    let logo_ev = Arc::clone(&logo_cache);
    let doc_id_ev = doc_id.clone();
    let res_id_ev = result_id.clone();
    let return_q_ev = return_query.clone();
    let detail_q_ev = detail_query.clone();
    let period_ev = period.clone();

    let preview: WoxPreview = api.wox_view_preview(
        doc_id.clone(),
        initial_tree.to_string(),
        move |event_ctx, wox_api, _rid, _did, event: WoxViewPreviewEvent| {
            if event.event_type == "hide" {
                if let Ok(mut st) = state_ev.lock() {
                    st.visible = false;
                }
                return;
            }
            if event.event_type == "show" {
                let need_chart = {
                    let Ok(mut st) = state_ev.lock() else {
                        return;
                    };
                    if st.visible {
                        return;
                    }
                    st.visible = true;
                    st.loading
                };

                // Load header logo & quote if missing.
                let cached_logo = logo_ev.lock().ok().and_then(|m| m.get(&key).cloned());
                let new_logo = if cached_logo.is_some() {
                    cached_logo
                } else if let Some(fetched) = fetch_png_logo(event_ctx, wox_api, &inst_ev) {
                    if let Ok(mut m) = logo_ev.lock() {
                        m.insert(key.clone(), fetched.clone());
                    }
                    Some(fetched)
                } else {
                    None
                };

                let current_quote = quote_ev.lock().ok().and_then(|q| q.clone());
                if current_quote.is_none() {
                    let fetcher = WoxHttpFetcher {
                        ctx: event_ctx,
                        api: wox_api,
                    };
                    let mut failures = Vec::new();
                    let fetched = if let Ok(mut c) = cache_ev.lock() {
                        quotes_with_fallback(
                            std::slice::from_ref(&inst_ev),
                            &mut c,
                            now_secs,
                            &fetcher,
                            &mut failures,
                        )
                        .into_iter()
                        .next()
                        .flatten()
                    } else {
                        None
                    };
                    if let Ok(mut q) = quote_ev.lock() {
                        *q = fetched;
                    }
                }

                if need_chart {
                    let fetcher = WoxHttpFetcher {
                        ctx: event_ctx,
                        api: wox_api,
                    };
                    match get_history(&inst_ev, &period_ev, &fetcher) {
                        Ok(hist) => {
                            if let Ok(mut c) = cache_ev.lock() {
                                c.set_history(hist_cache_key.clone(), hist.clone(), now_secs);
                            }
                            if let Ok(mut st) = state_ev.lock() {
                                st.history = Some(hist);
                                st.loading = false;
                                st.error = false;
                            }
                        }
                        Err(_) => {
                            if let Ok(mut st) = state_ev.lock() {
                                st.loading = false;
                                st.error = true;
                            }
                        }
                    }
                }

                let tree_str = {
                    let Ok(mut st) = state_ev.lock() else {
                        return;
                    };
                    if !st.visible {
                        return;
                    }
                    if new_logo.is_some() {
                        st.logo = new_logo;
                    }
                    let q_guard = quote_ev.lock().ok();
                    build_detail_tree(&inst_ev, q_guard.as_deref().and_then(|o| o.as_ref()), &st, t)
                        .to_string()
                };
                wox_api.update_result(
                    event_ctx,
                    UpdatableResult::new(res_id_ev.clone())
                        .with_preview(WoxPreview::wox_view(doc_id_ev.clone(), tree_str)),
                );
                return;
            }

            if event.event_type.is_empty() && event.handler == "period" {
                let next_period = event
                    .args
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !valid_period(next_period) {
                    return;
                }
                if next_period == period_ev {
                    let should_retry = state_ev.lock().is_ok_and(|st| st.visible && st.error);
                    if should_retry {
                        let fetcher = WoxHttpFetcher {
                            ctx: event_ctx,
                            api: wox_api,
                        };
                        match get_history(&inst_ev, &period_ev, &fetcher) {
                            Ok(hist) => {
                                if let Ok(mut c) = cache_ev.lock() {
                                    c.set_history(hist_cache_key.clone(), hist.clone(), now_secs);
                                }
                                if let Ok(mut st) = state_ev.lock() {
                                    st.history = Some(hist);
                                    st.loading = false;
                                    st.error = false;
                                }
                            }
                            Err(_) => {
                                if let Ok(mut st) = state_ev.lock() {
                                    st.loading = false;
                                    st.error = true;
                                }
                            }
                        }
                        if let Ok(st) = state_ev.lock() {
                            if st.visible {
                                let q_guard = quote_ev.lock().ok();
                                let tree_str = build_detail_tree(
                                    &inst_ev,
                                    q_guard.as_deref().and_then(|o| o.as_ref()),
                                    &st,
                                    t,
                                )
                                .to_string();
                                wox_api.update_result(
                                    event_ctx,
                                    UpdatableResult::new(res_id_ev.clone()).with_preview(
                                        WoxPreview::wox_view(doc_id_ev.clone(), tree_str),
                                    ),
                                );
                            }
                        }
                    }
                    return;
                }

                let mut ctx_data = HashMap::new();
                ctx_data.insert("stockQuery".to_string(), detail_q_ev.clone());
                ctx_data.insert(
                    "stockDetail".to_string(),
                    serde_json::to_string(&inst_ev).unwrap_or_default(),
                );
                ctx_data.insert("stockReturnQuery".to_string(), return_q_ev.clone());
                ctx_data.insert("stockPeriod".to_string(), next_period.to_string());
                wox_api.change_query(
                    event_ctx,
                    PlainQuery::input(detail_q_ev.clone()).with_context_data(ctx_data),
                );
            }
        },
    );

    let back_action = api
        .action(ctx, "i18n:action_back", move |event_ctx, wox_api, _| {
            if let Ok(mut st) = state.lock() {
                st.visible = false;
            }
            wox_api.change_query(event_ctx, PlainQuery::input(return_query.clone()));
        })
        .with_icon(crate::presentation::action_back_icon())
        .with_default(true)
        .with_prevent_hide(true);

    let title = initial_quote
        .as_ref()
        .map(|q| q.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| instrument.name.clone());

    QueryResult::new(title)
        .with_id(result_id)
        .with_icon(quote_icon(initial_quote.and_then(|q| q.change)))
        .with_preview(preview)
        .with_actions(vec![back_action])
}
