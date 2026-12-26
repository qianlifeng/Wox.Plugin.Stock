use crate::detail_query;
use crate::history::{
    find_period, history_url, parse_history_series, HistoryPoint, PeriodSpec, DEFAULT_PERIOD,
    INTRADAY,
};
use crate::instruments::{finite_number, infer_instrument, Instrument, Market};
use crate::presentation::{logo_url, price_symbol, signed_fixed};
use crate::providers::{currency_for_market, ProviderId, Quote};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use wox_plugin::{
    PlainQuery, RunWidgetActionOption, WidgetAction, WidgetChartPage, WidgetRequest,
    WidgetSnapshot, WidgetTextSpan, WidgetTextTone,
};

pub(super) const ID: &str = "stock-chart";

fn configured_stocks(settings: &HashMap<String, String>) -> Vec<Instrument> {
    let mut seen = HashSet::new();
    settings
        .get("symbol")
        .into_iter()
        .flat_map(|input| {
            input.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | '、' | ';' | '；'))
        })
        .filter_map(infer_instrument)
        .filter(|stock| seen.insert(stock.code.clone()))
        .collect()
}

fn configured_period(settings: &HashMap<String, String>) -> PeriodSpec {
    settings
        .get("period")
        .and_then(|key| find_period(key))
        .unwrap_or(DEFAULT_PERIOD)
}

#[derive(Clone, Copy)]
struct DailyHeader {
    price: f64,
    percent: f64,
}

// Fetch each history range and each daily quote once across all widget instances.
pub(super) fn snapshots(
    requests: &[WidgetRequest],
    candidates: &[WidgetRequest],
    fresh: HashMap<String, Quote>,
    fetch: impl FnOnce(&[String]) -> Vec<Result<String, String>>,
    translate: impl Fn(&str) -> String,
) -> Vec<WidgetSnapshot> {
    let mut cards = Vec::new();
    let mut urls = BTreeSet::new();
    if !requests.iter().any(|r| r.widget_id == ID) {
        return Vec::new();
    }
    // Only this refresh's Yahoo regular-session quote can stand in for a
    // chart header. A cached price or another exchange may have a different close.
    // Drop the watchlist rows before downloading and parsing chart history.
    let daily_quotes: HashMap<_, _> = fresh
        .into_values()
        .filter(|q| q.market == Market::Us && q.provider_id == ProviderId::Yahoo)
        .filter_map(|q| {
            let header = DailyHeader {
                price: q.price,
                percent: q.change_percent?,
            };
            Some((q.symbol, header))
        })
        .collect();
    for (req, candidate) in requests
        .iter()
        .map(|r| (r, false))
        .chain(candidates.iter().map(|r| (r, true)))
        .filter(|(r, _)| r.widget_id == ID)
    {
        let period = configured_period(&req.settings);
        let mut stocks = Vec::new();
        for stock in configured_stocks(&req.settings) {
            let symbol = ProviderId::Yahoo.symbol_for(&stock);
            let history = history_url(&symbol, period);
            let daily = history_url(&symbol, INTRADAY);
            let header = if period == INTRADAY {
                None
            } else {
                daily_quotes.get(symbol.as_str()).copied()
            };
            if !candidate {
                // An intraday plot still needs its full series even with a fresh header.
                urls.insert(history.clone());
                if header.is_none() {
                    urls.insert(daily.clone());
                }
            }
            stocks.push((stock, history, daily, header));
        }
        cards.push((&req.instance_id, stocks, candidate));
    }
    if cards.is_empty() {
        return Vec::new();
    }
    let urls: Vec<_> = urls.into_iter().collect();
    let responses = if urls.is_empty() {
        Vec::new()
    } else {
        fetch(&urls)
    };
    let results: HashMap<_, _> = urls
        .into_iter()
        .zip(responses)
        .filter_map(|(url, response)| {
            let series = ChartSeries::from_response(&response.ok()?)?;
            Some((url, series))
        })
        .collect();
    let details = translate("action_detail");
    let stock_details = translate("widget_view_details");
    let unavailable = translate("quote_unavailable");
    let mut snapshots = Vec::new();
    for (id, stocks, candidate) in cards {
        // An early snapshot is optional. Never advance its deadline on partial coverage.
        if candidate
            && (stocks.is_empty()
                || stocks.iter().any(|(_, history, daily, header)| {
                    !results.contains_key(history)
                        || (header.is_none() && !results.contains_key(daily))
                }))
        {
            continue;
        }
        let mut card = WidgetSnapshot {
            instance_id: id.clone(),
            ..Default::default()
        };
        if stocks.is_empty() {
            card.title = Some(translate("widget_stock_chart_enter_code"));
            card.chart = Some(empty_chart());
            snapshots.push(card);
            continue;
        }
        let mut pages = Vec::new();
        let mut actions = Vec::new();
        let mut has_quote = false;
        let multiple = stocks.len() > 1;
        for (stock, history, daily, header) in stocks {
            let mut page = match results
                .get(&history)
                .and_then(|series| chart_page(&stock, series, results.get(&daily), header))
            {
                Some(page) => {
                    has_quote = true;
                    page
                }
                None => WidgetChartPage {
                    title: Some(stock.code.clone()),
                    title_icon: logo_url(&stock).map(|url| format!("url:{url}")),
                    title_accessory: Some(vec![WidgetTextSpan {
                        text: unavailable.clone(),
                        ..Default::default()
                    }]),
                    chart: empty_chart(),
                    ..Default::default()
                },
            };
            let action_id = format!("detail/{}", stock.code);
            actions.push(WidgetAction {
                id: action_id.clone(),
                title: if multiple {
                    stock_details.replace("{stock}", &stock.code)
                } else {
                    details.clone()
                },
                ..Default::default()
            });
            page.action_id = Some(action_id);
            pages.push(page);
        }
        if !has_quote {
            // A failed refresh lets Wox retain the last successful snapshot.
            card.error = Some(unavailable.clone());
        } else if multiple {
            card.chart_pages = Some(pages);
            card.actions = Some(actions);
        } else if let Some(page) = pages.pop() {
            card.title = page.title;
            card.title_icon = page.title_icon;
            card.title_accessory = page.title_accessory;
            card.chart = Some(page.chart);
            card.actions = Some(actions);
        }
        snapshots.push(card);
    }
    snapshots
}

fn empty_chart() -> Value {
    json!({"type": "line-chart", "props": {"values": []}})
}

struct ChartSeries {
    points: Vec<HistoryPoint>,
    meta: Value,
}

impl ChartSeries {
    fn from_response(body: &str) -> Option<Self> {
        let mut body: Value = serde_json::from_str(body).ok()?;
        let result = body.get_mut("chart")?.get_mut("result")?.get_mut(0)?;
        let mut points = parse_history_series(result)
            .map(|s| s.points)
            .unwrap_or_default();
        let meta = result.get_mut("meta").map(Value::take).unwrap_or_default();
        if let Some(price) = finite_number(&meta["regularMarketPrice"]).filter(|v| *v > 0.0) {
            // Keep the freshest trade, including an opening print before the first bar.
            let time = meta["regularMarketTime"].as_u64().unwrap_or(0);
            match points.last_mut() {
                Some(last) if last.time == time => last.price = price,
                Some(last) if last.time > time => {}
                _ => points.push(HistoryPoint { time, price }),
            }
        }
        (!points.is_empty()).then_some(Self { points, meta })
    }
}

// Yahoo's chartPreviousClose belongs to the requested range. Only the one-day
// response can supply that field as the baseline for the daily percentage.
fn chart_page(
    stock: &Instrument,
    series: &ChartSeries,
    daily: Option<&ChartSeries>,
    header: Option<DailyHeader>,
) -> Option<WidgetChartPage> {
    let quote = daily.unwrap_or(series);
    let price = header.map_or(quote.points.last()?.price, |q| q.price);
    let values: Vec<_> = series.points.iter().map(|p| p.price).collect();
    let previous = daily.and_then(|day| {
        ["previousClose", "chartPreviousClose"]
            .iter()
            .find_map(|key| finite_number(&day.meta[*key]).filter(|v| *v > 0.0))
    });
    let percent = header
        .map(|q| q.percent)
        .or_else(|| previous.map(|close| (price - close) / close * 100.0))
        .or_else(|| {
            if finite_number(&quote.meta["regularMarketPrice"]) == Some(price) {
                finite_number(&quote.meta["regularMarketChangePercent"])
            } else {
                None
            }
        })
        .filter(|p| p.is_finite());
    let currency = quote.meta["currency"]
        .as_str()
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| currency_for_market(stock.market));
    let mut readings = vec![WidgetTextSpan {
        text: format!("{}{price:.2}", price_symbol(currency)),
        ..Default::default()
    }];
    let (line_color, tone) = match percent {
        Some(pct) if pct > 0.0 => ("$success", Some(WidgetTextTone::Positive)),
        Some(pct) if pct < 0.0 => ("$error", Some(WidgetTextTone::Negative)),
        _ => ("$textSecondary", None),
    };
    if let Some(pct) = percent {
        readings.push(WidgetTextSpan {
            text: format!("{}%", signed_fixed(Some(pct), 2)),
            tone,
            ..Default::default()
        });
    }
    Some(WidgetChartPage {
        title: Some(stock.code.clone()),
        title_icon: logo_url(stock).map(|url| format!("url:{url}")),
        title_accessory: Some(readings),
        chart: json!({"type": "line-chart", "props": {
            "values": values,
            "label": stock.code,
            "style": {"color": line_color},
            "chart": {"fill": true, "lineWidth": 1, "plotPadding": 1, "hover": false, "showPoints": values.len() == 1}
        }}),
        ..Default::default()
    })
}

// A saved action from a previous symbol must not open a different stock after reconfiguration.
pub(super) fn action_query(option: &RunWidgetActionOption) -> Option<PlainQuery> {
    let code = option.action_id.strip_prefix("detail/")?;
    let stock = configured_stocks(&option.settings)
        .into_iter()
        .find(|stock| stock.code == code)?;
    let mut query = detail_query(&stock, "stock ");
    query.context_data.insert(
        "stockPeriod".into(),
        configured_period(&option.settings).key.into(),
    );
    Some(query)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: &str, code: &str) -> WidgetRequest {
        WidgetRequest {
            instance_id: id.into(),
            widget_id: ID.into(),
            settings: HashMap::from([("symbol".into(), code.into())]),
            ..Default::default()
        }
    }

    #[test]
    fn period_setting_matches_available_history() {
        let manifest: Value = serde_json::from_str(include_str!("../../plugin.json")).unwrap();
        let widget = manifest["Widgets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["Id"] == ID)
            .unwrap();
        let period = widget["SettingDefinitions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["Value"]["Key"] == "period")
            .unwrap();
        assert_eq!(period["Type"], "select");
        let value = &period["Value"];
        assert_eq!(value["DefaultValue"], DEFAULT_PERIOD.key);
        let keys: Vec<_> = value["Options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["Value"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            crate::history::PERIODS
                .iter()
                .map(|p| p.key)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn instances_share_requests_and_fail_independently() {
        let mut intraday = request("day", "AAPL");
        intraday.settings.insert("period".into(), "intraday".into());
        let mut invalid = request("same", "AAPL");
        invalid.settings.insert("period".into(), "unknown".into());
        let requests = [
            request("us", " aapl "),
            invalid,
            intraday,
            request("hk", "700"),
            request("cn", "600519"),
            request("blank", ""),
        ];
        let cards = snapshots(
            &requests,
            &[
                request("covered", "AAPL"),
                request("uncovered", "MSFT"),
                request("partial", "AAPL,MSFT"),
            ],
            HashMap::new(),
            |urls| {
                assert_eq!(urls.len(), 6);
                urls.iter().map(|url| {
                    if url.contains("600519.SS?") { return Err("offline".into()); }
                    assert!(url.contains("0700.HK?") || url.contains("AAPL?"));
                    let (prices, previous) = if url.ends_with("?range=1y&interval=1d") {
                        ([55.0, 96.0], 50.0)
                    } else {
                        assert!(url.ends_with("?range=1d&interval=5m"));
                        ([95.0, 97.0], 100.0)
                    };
                    Ok(json!({"chart":{"result":[{"timestamp":[1,2], "indicators":{"quote":[{"close":prices}]},
                        "meta":{"chartPreviousClose":previous,"regularMarketPrice":98.0,"regularMarketTime":4}}]}}).to_string())
                }).collect()
            },
            str::to_owned,
        );
        let by_id: HashMap<_, _> = cards
            .into_iter()
            .map(|s| (s.instance_id.clone(), s))
            .collect();
        assert_eq!(by_id["us"].title.as_deref(), Some("AAPL"));
        let us = serde_json::to_value(&by_id["us"]).unwrap();
        assert_eq!(
            us["TitleAccessory"],
            json!([{"Text":"$98.00"},{"Text":"-2.00%","Tone":"negative"}])
        );
        assert_eq!(
            us["TitleIcon"],
            "url:https://financialmodelingprep.com/image-stock/AAPL.png"
        );
        assert_eq!(by_id["same"].chart, by_id["us"].chart);
        assert_eq!(by_id["covered"].chart, by_id["us"].chart);
        assert!(!by_id.contains_key("uncovered"));
        assert!(!by_id.contains_key("partial"));
        assert_eq!(
            by_id["us"].chart.as_ref().unwrap()["props"]["values"],
            json!([55.0, 96.0, 98.0])
        );
        let day = serde_json::to_value(&by_id["day"]).unwrap();
        assert_eq!(day["TitleAccessory"], us["TitleAccessory"]);
        assert_eq!(day["Chart"]["props"]["values"], json!([95.0, 97.0, 98.0]));
        assert_eq!(by_id["hk"].title.as_deref(), Some("00700"));
        assert_eq!(
            by_id["hk"].title_accessory.as_ref().unwrap()[0].text,
            "HK$98.00"
        );
        assert!(by_id["hk"]
            .title_icon
            .as_deref()
            .unwrap()
            .ends_with("/0700.HK.png"));
        assert!(by_id["cn"].error.is_some());
        assert_eq!(
            by_id["blank"].title.as_deref(),
            Some("widget_stock_chart_enter_code")
        );
    }

    #[test]
    fn multiple_symbols_keep_input_order_and_independent_actions() {
        let req = request("mixed", "tsla，700、aapl TSLA, 00700;600519 MSFT");
        let mut cards = snapshots(
            std::slice::from_ref(&req),
            &[],
            HashMap::new(),
            |urls| {
                assert_eq!(urls.len(), 10);
                urls.iter().map(|url| {
                    let price = if url.contains("TSLA?") { 20 } else if url.contains("AAPL?") { 30 }
                        else if url.contains("600519.SS?") { 40 } else { return Err("offline".into()); };
                    Ok(json!({"chart":{"result":[{"meta":{"regularMarketPrice":price,"previousClose":20}}]}}).to_string())
                }).collect()
            },
            str::to_owned,
        );
        assert_eq!(cards.len(), 1);
        let card = cards.pop().unwrap();
        let pages = card.chart_pages.unwrap();
        let actions = card.actions.unwrap();
        for (index, (code, price)) in [
            ("TSLA", "$20.00"),
            ("00700", "quote_unavailable"),
            ("AAPL", "$30.00"),
            ("600519", "¥40.00"),
            ("MSFT", "quote_unavailable"),
        ]
        .iter()
        .enumerate()
        {
            let page = &pages[index];
            assert_eq!(page.title.as_deref(), Some(*code));
            assert_eq!(page.title_accessory.as_ref().unwrap()[0].text, *price);
            assert_eq!(page.action_id.as_deref(), Some(actions[index].id.as_str()));
            let action = RunWidgetActionOption {
                settings: req.settings.clone(),
                action_id: actions[index].id.clone(),
                ..Default::default()
            };
            assert_eq!(
                action_query(&action).unwrap().query_text,
                format!("stock detail {code}")
            );
        }
        assert_eq!(pages[1].chart["props"]["values"], json!([]));
        assert_eq!(pages[2].chart["props"]["values"], json!([30.0]));
        assert_eq!(
            pages[2].title_accessory.as_ref().unwrap()[1].text,
            "+50.00%"
        );
        assert!(pages[2]
            .title_icon
            .as_deref()
            .unwrap()
            .ends_with("/AAPL.png"));
        assert!(action_query(&RunWidgetActionOption {
            settings: req.settings,
            action_id: "detail/NVDA".into(),
            ..Default::default()
        })
        .is_none());
    }

    #[test]
    fn watchlist_shares_only_fresh_matching_headers_and_never_supplies_plot_points() {
        let mut quote = crate::providers::parse_yahoo_chart(
            r#"{"chart":{"result":[{"meta":{"regularMarketPrice":110,"regularMarketChangePercent":10,"symbol":"AAPL"}}]}}"#,
            "AAPL",
            100,
        )
        .unwrap();
        let mut day = request("day", "AAPL");
        day.settings.insert("period".into(), "intraday".into());
        for (source, change, reuse) in [
            (ProviderId::Yahoo, Some(10.0), true),
            (ProviderId::Tencent, Some(10.0), false),
            (ProviderId::Yahoo, None, false),
        ] {
            quote.provider_id = source;
            quote.change_percent = change;
            let fresh = HashMap::from([("105.AAPL".into(), quote.clone())]);
            let mut cards = snapshots(
                &[request("year", "AAPL")],
                &[day.clone(), request("duplicate", "AAPL")],
                fresh,
                |urls| {
                    assert_eq!(urls.len(), if reuse { 1 } else { 2 });
                    urls.iter()
                        .map(|url| {
                            if reuse {
                                assert!(url.ends_with("range=1y&interval=1d"));
                            }
                            Ok(json!({"chart":{"result":[{"meta":{"regularMarketPrice":105,"previousClose":100}}]}}).to_string())
                        })
                        .collect()
                },
                str::to_owned,
            );
            assert_eq!(cards.len(), if reuse { 2 } else { 3 });
            assert_eq!(cards.pop().unwrap().instance_id, "duplicate");
            let header = cards[0].title_accessory.as_ref().unwrap();
            assert_eq!(header[0].text, if reuse { "$110.00" } else { "$105.00" });
            assert_eq!(header[1].text, if reuse { "+10.00%" } else { "+5.00%" });
        }
        quote.change_percent = Some(10.0);
        let cards = snapshots(
            &[day],
            &[],
            HashMap::from([("105.AAPL".into(), quote)]),
            |urls| {
                assert_eq!(urls.len(), 1);
                assert!(urls[0].ends_with("range=1d&interval=5m"));
                vec![Ok(json!({"chart":{"result":[{"timestamp":[1,2],"indicators":{"quote":[{"close":[100,110]}]},"meta":{"previousClose":100}}]}}).to_string())]
            },
            str::to_owned,
        );
        assert_eq!(
            cards[0].chart.as_ref().unwrap()["props"]["values"],
            json!([100.0, 110.0])
        );
    }

    #[test]
    fn trend_line_tracks_the_daily_change() {
        let stock = infer_instrument("AAPL").unwrap();
        for (previous, color) in [
            (Some(90.0), "$success"),
            (Some(110.0), "$error"),
            (Some(100.0), "$textSecondary"),
            (None, "$textSecondary"),
        ] {
            let body = json!({"chart":{"result":[{"meta":{"regularMarketPrice":100.0,"previousClose":previous}}]}});
            let series = ChartSeries::from_response(&body.to_string()).unwrap();
            let card = chart_page(&stock, &series, Some(&series), None).unwrap();
            let chart = card.chart;
            let props = &chart["props"];
            assert_eq!(props["style"]["color"], color);
            assert_eq!(props["chart"]["lineWidth"], 1);
            assert_eq!(props["chart"]["fill"], true);
            assert!(props["chart"].get("fillColor").is_none());
        }
    }

    #[test]
    fn missing_daily_quote_does_not_turn_period_return_into_daily_change() {
        let stock = infer_instrument("AAPL").unwrap();
        let body = json!({"chart":{"result":[{"meta":{"regularMarketPrice":100.0,"chartPreviousClose":50.0}}]}});
        let series = ChartSeries::from_response(&body.to_string()).unwrap();
        let card = chart_page(&stock, &series, None, None).unwrap();
        assert_eq!(
            serde_json::to_value(card).unwrap()["TitleAccessory"],
            json!([{"Text":"$100.00"}])
        );
    }

    #[test]
    fn opening_tick_and_stale_widget_actions() {
        let stock = infer_instrument("BRK.B").unwrap();
        assert_eq!(ProviderId::Yahoo.symbol_for(&stock), "BRK-B");
        let data = json!({"chart":{"result":[{"meta":{"regularMarketPrice":320.0}}]}});
        let series = ChartSeries::from_response(&data.to_string()).unwrap();
        let card = chart_page(&stock, &series, Some(&series), None).unwrap();
        assert_eq!(card.title.as_deref(), Some("BRK.B"));
        assert_eq!(card.chart["props"]["values"], json!([320.0]));
        assert_eq!(
            serde_json::to_value(&card).unwrap()["TitleAccessory"],
            json!([{"Text":"$320.00"}])
        );
        assert!(card.title_icon.as_deref().unwrap().ends_with("/BRK-B.png"));
        let mut action = RunWidgetActionOption {
            settings: request("chart", "BRK.B").settings,
            widget_id: ID.into(),
            action_id: "detail/BRK.B".into(),
            ..Default::default()
        };
        let query = action_query(&action).unwrap();
        assert_eq!(query.query_text, "stock detail BRK.B");
        assert_eq!(query.context_data["stockPeriod"], "year");
        action.settings.insert("period".into(), "fiveYears".into());
        assert_eq!(
            action_query(&action).unwrap().context_data["stockPeriod"],
            "fiveYears"
        );
        action.settings = request("chart", "TSLA").settings;
        assert!(action_query(&action).is_none());
    }
}
