mod stock_chart;

use crate::instruments::{instrument_key, Instrument};
use crate::presentation::{
    format_fixed, logo_url, order_quote_rows, signed_fixed, POST_ICON_PATH, PRE_ICON_PATH,
    SORT_DEFAULT,
};
use crate::providers::{quotes_with_fallback, Quote, TtlCache, WoxHttpFetcher, QUOTE_TTL_SECS};
use crate::{detail_query, now_secs, save_persisted_watchlist_quotes, StockPlugin};
use std::collections::HashMap;
use wox_plugin::{
    Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, PlainQuery, PluginResult,
    RunWidgetActionOption, WidgetAction, WidgetItem, WidgetRequest, WidgetSnapshot, WidgetTextSpan,
    WidgetTextTone, WoxApi,
};

const WATCHLIST: &str = "watchlist";
const OPEN_WATCHLIST: &str = "open-watchlist";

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
        snapshots.extend(watchlist_snapshots(
            plugin,
            ctx,
            api,
            &option.reason,
            instances,
        )?);
    }
    Ok(GetWidgetSnapshotsResult { snapshots })
}

// The scheduled watchlist and homepage consume the same locally persisted quotes.
fn watchlist_snapshots(
    plugin: &StockPlugin,
    ctx: &Context,
    api: &WoxApi,
    reason: &str,
    instances: Vec<WidgetRequest>,
) -> PluginResult<Vec<WidgetSnapshot>> {
    let (instruments, previous, darwin) = {
        let state = plugin.state.lock().map_err(|e| e.to_string())?;
        (
            state.watchlist.clone(),
            state.watchlist_quotes.clone(),
            state.platform.eq_ignore_ascii_case("darwin"),
        )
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
    let cards = instances
        .into_iter()
        .map(|request| {
            watchlist_card(
                &instruments,
                &fresh,
                &previous,
                use_scheduled,
                request,
                darwin,
                |key| api.get_translation(ctx, key),
            )
        })
        .collect();
    if fresh.iter().any(|(key, q)| previous.get(key) != Some(q)) {
        let persisted = {
            let mut state = plugin.state.lock().map_err(|e| e.to_string())?;
            state.watchlist_quotes.extend(fresh);
            state.watchlist_quotes.clone()
        };
        save_persisted_watchlist_quotes(ctx, api, &persisted);
    }

    Ok(cards)
}

fn text_span(text: String) -> WidgetTextSpan {
    WidgetTextSpan {
        text,
        ..Default::default()
    }
}

fn percent_span(value: Option<f64>) -> Option<WidgetTextSpan> {
    let pct = value.filter(|v| v.is_finite())?;
    Some(WidgetTextSpan {
        text: format!("{}%", signed_fixed(Some(pct), 2)),
        tone: if pct > 0.0 {
            Some(WidgetTextTone::Positive)
        } else if pct < 0.0 {
            Some(WidgetTextTone::Negative)
        } else {
            None
        },
        ..Default::default()
    })
}

// Wox shrink-wraps each span. Measure in figure spaces, compensating for
// proportional digits in the macOS 12pt system font. Other platforms use
// a digit per figure space. Keep the original numbers and colors intact.
fn number_width(text: &str, darwin: bool) -> f64 {
    if !darwin {
        return text.chars().count() as f64;
    }
    let points: f64 = text
        .chars()
        .map(|c| match c {
            '1' => 5.57,
            '2' => 7.24,
            '4' | '6' | '8' | '9' => 7.66,
            '5' => 7.42,
            '7' => 6.83,
            '-' => 5.66,
            '.' => 2.8, // Includes kerning with the neighboring digits.
            '%' => 11.1,
            _ => 7.56,
        })
        .sum();
    (points - if text.contains("7.") { 0.9 } else { 0.0 }) / 7.56
}

fn column_padding(figures: f64, darwin: bool) -> String {
    let mut spaces = "\u{2007}".repeat(figures.floor() as usize);
    if darwin {
        // Nine hair spaces occupy one figure space at the default size.
        let hairs = (figures.fract() * 9.0).round() as usize;
        spaces.push_str(&"\u{2009}".repeat(hairs / 2));
        if hairs % 2 == 1 {
            spaces.push('\u{200a}');
        }
    }
    spaces
}

// The row is anchored on the right. Padding a value on the left aligns
// everything preceding it, including the session icon in the same span.
fn align_columns(rows: &mut [WidgetItem], darwin: bool) {
    let mut widths = [0.0_f64; 4];
    for spans in rows.iter().filter_map(|r| r.accessories.as_ref()) {
        for (i, span) in spans.iter().enumerate().skip(1) {
            widths[i] = widths[i].max(number_width(&span.text, darwin));
        }
    }
    for spans in rows.iter_mut().filter_map(|r| r.accessories.as_mut()) {
        // A single span is the quote-unavailable message.
        if spans.len() == 1 {
            continue;
        }
        for (i, &width) in widths.iter().enumerate().skip(1) {
            if width == 0.0 {
                continue;
            }
            if spans.len() == i {
                spans.push(text_span(String::new()));
            }
            let span = &mut spans[i];
            let mut gap = width - number_width(&span.text, darwin);
            if i == 2 && span.icon.is_none() {
                // Missing session: reserve the 12pt icon and its 2pt inset.
                gap += if darwin { 14.0 / 7.56 } else { 2.0 };
            }
            span.text.insert_str(0, &column_padding(gap, darwin));
        }
    }
}

// Build a list with an action for the full watchlist even when no symbols have been added.
fn watchlist_card(
    instruments: &[Instrument],
    quotes: &HashMap<String, Quote>,
    last_quotes: &HashMap<String, Quote>,
    use_scheduled: bool,
    request: WidgetRequest,
    darwin: bool,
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
    let pre = translate("session_pre");
    let post = translate("session_post");
    let width = request.width;
    let sort = request
        .settings
        .get("sort")
        .map(String::as_str)
        .unwrap_or(SORT_DEFAULT);
    let values: Vec<_> = instruments
        .iter()
        .map(|inst| {
            let key = instrument_key(inst);
            quotes.get(&key).or_else(|| last_quotes.get(&key)).cloned()
        })
        .collect();
    let rows = order_quote_rows(instruments, &values, sort);
    // Pick one layout for the entire card, including cached and mixed-market rows.
    let compact = width < 6
        || (width == 6
            && values.iter().flatten().any(|q| {
                q.extended
                    .as_ref()
                    .is_some_and(|ext| format!("{:.2}{:.2}", q.price, ext.price).len() > 13)
            }));
    for row in rows {
        let inst = &row.instrument;
        let key = instrument_key(inst);
        let quote = row.quote.as_ref();
        let mut accessories = Vec::new();
        let is_cached = quote.is_some() && !use_scheduled && !quotes.contains_key(&key);
        if let Some(q) = quote {
            accessories.push(text_span(format_fixed(Some(q.price), 2)));
            accessories.push(percent_span(q.change_percent).unwrap_or_default());
            if let Some(ext) = q.extended.as_ref().filter(|_| width >= 5) {
                let session = match ext.session.as_str() {
                    "pre" => Some((&pre, PRE_ICON_PATH)),
                    "post" => Some((&post, POST_ICON_PATH)),
                    _ => None,
                };
                if let Some((label, path)) = session {
                    let price = format_fixed(Some(ext.price), 2);
                    let mut change = percent_span(ext.change_percent);
                    let mut session = if compact {
                        change.take().unwrap_or_else(|| text_span(price.clone()))
                    } else {
                        text_span(price.clone())
                    };
                    session.icon = Some(format!(
                        r##"svg:<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12"><path fill="#FFC043" d="{path}"/></svg>"##
                    ));
                    session.tooltip = Some(format!("{label} {price}"));
                    accessories.push(session);
                    accessories.extend(change);
                }
            }
        } else {
            accessories.push(text_span(unavailable.clone()));
        }
        let action = format!("detail/{key}");
        actions.push(WidgetAction {
            id: action.clone(),
            title: detail_label.replace("{stock}", &inst.code),
            ..Default::default()
        });
        items.push(WidgetItem {
            id: key,
            title: inst.code.clone(),
            subtitle: is_cached.then(|| cached.clone()),
            icon: logo_url(inst).map(|url| format!("url:{url}")),
            accessories: Some(accessories),
            action_id: Some(action),
            ..Default::default()
        });
    }
    align_columns(&mut items, darwin);
    WidgetSnapshot {
        instance_id: request.instance_id,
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
    fn watchlist_sort_is_per_instance_and_uses_fresh_and_cached_quotes() {
        let stocks = normalize_watchlist(
            r#"[{"market":"us","code":"AAPL","shares":"10","avgCost":"100"},{"market":"us","code":"AMD","shares":"1","avgCost":"10"},{"market":"us","code":"TSLA"}]"#,
        );
        let mut a = parse_eastmoney_single(r#"{"rc":0,"data":{"f43":105,"f170":-1}}"#)
            .unwrap()
            .pop()
            .unwrap();
        let fresh = HashMap::from([(instrument_key(&stocks[0]), a.clone())]);
        a.price = 20.0;
        a.change_percent = Some(2.0);
        let previous = HashMap::from([(instrument_key(&stocks[1]), a)]);
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../plugin.json")).unwrap();
        let setting = &manifest["Widgets"][0]["SettingDefinitions"][0]["Value"];
        assert_eq!(setting["Key"], "sort");
        assert_eq!(setting["DefaultValue"], SORT_DEFAULT);
        let options = setting["Options"].as_array().unwrap();
        assert_eq!(options.len(), 7);
        for option in options {
            let sort = option["Value"].as_str().unwrap();
            let expected = match sort {
                "default" | "asc" | "profit_desc" | "return_asc" => ["AAPL", "AMD", "TSLA"],
                "desc" | "profit_asc" | "return_desc" => ["AMD", "AAPL", "TSLA"],
                _ => panic!("unexpected sort {sort}"),
            };
            let request = WidgetRequest {
                instance_id: sort.into(),
                settings: HashMap::from([("sort".into(), sort.into())]),
                ..Default::default()
            };
            let card = watchlist_card(
                &stocks,
                &fresh,
                &previous,
                false,
                request,
                false,
                str::to_owned,
            );
            assert_eq!(card.instance_id, sort);
            let rows = card.items.unwrap();
            assert_eq!(
                rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                rows[0].action_id.as_deref(),
                Some(format!("detail/us:{}", expected[0]).as_str())
            );
        }
    }

    #[test]
    fn watchlist_keeps_later_pages_and_actions() {
        let input: Vec<_> = (600001..=600027)
            .map(|code| serde_json::json!({"market":"a","code":code.to_string()}))
            .collect();
        let stocks = normalize_watchlist(&serde_json::to_string(&input).unwrap());
        let card = watchlist_card(
            &stocks,
            &HashMap::new(),
            &HashMap::new(),
            true,
            WidgetRequest {
                width: 6,
                ..Default::default()
            },
            false,
            str::to_owned,
        );
        let rows = card.items.unwrap();
        assert_eq!(rows.len(), 27);
        assert_eq!(rows[12].title, "600013");
        let option = RunWidgetActionOption {
            widget_id: WATCHLIST.into(),
            action_id: rows[26].action_id.clone().unwrap(),
            ..Default::default()
        };
        assert_eq!(
            action_query(&stocks, &option).unwrap().query_text,
            "stock detail 600027"
        );
    }

    #[test]
    fn mixed_quotes_reserve_the_same_columns() {
        let row = |change: &str, price: Option<&str>| {
            let mut spans = vec![text_span("90.00".into()), text_span(change.into())];
            if let Some(value) = price {
                let mut session = text_span(value.into());
                session.icon = Some("icon".into());
                spans.push(session);
                spans.push(text_span(change.into()));
            }
            WidgetItem {
                accessories: Some(spans),
                ..Default::default()
            }
        };
        let mut rows = [
            row("-1.11%", Some("91.11")),
            row("+10.88%", Some("100.88")),
            row("", None),
        ];
        align_columns(&mut rows, true);
        let first = rows[0].accessories.as_ref().unwrap();
        let last = rows[2].accessories.as_ref().unwrap();
        assert_eq!(first[2].text.trim_start(), "91.11");
        assert_eq!(first[2].icon.as_deref(), Some("icon"));
        assert_eq!(last.len(), 4);
        assert!(last[1..]
            .iter()
            .all(|s| !s.text.is_empty() && s.text.trim().is_empty() && s.icon.is_none()));
        assert!(number_width("111", true) < number_width("888", true));
        assert_eq!(column_padding(2.0, false), "\u{2007}\u{2007}");
    }

    #[test]
    fn extended_hours_adapt_to_each_watchlist_width() {
        let stocks = normalize_watchlist(r#"[{"market":"us","code":"AAPL"}]"#);
        let mut q = crate::providers::parse_yahoo_chart(
            r#"{"chart":{"result":[{"meta":{"regularMarketPrice":100,"regularMarketChangePercent":-1,"fulldayPrice":101,"fulldayChangePercent":1,"currentTradingPeriod":{"pre":{"start":1,"end":10}}}}]}}"#,
            "AAPL", 5
        ).unwrap();
        let spans = |width, quote: &Quote| {
            let previous = HashMap::from([(instrument_key(&stocks[0]), quote.clone())]);
            let card = watchlist_card(
                &stocks,
                &HashMap::new(),
                &previous,
                true,
                WidgetRequest {
                    width,
                    ..Default::default()
                },
                true,
                |key| match key {
                    "session_pre" => "盘前".into(),
                    "session_post" => "盘后".into(),
                    _ => key.into(),
                },
            );
            card.items.unwrap().remove(0).accessories.unwrap()
        };
        assert_eq!(spans(4, &q).len(), 2);
        let medium = spans(5, &q);
        assert_eq!(medium.len(), 3);
        assert_eq!(medium[2].text, "+1.00%");
        assert!(matches!(medium[2].tone, Some(WidgetTextTone::Positive)));
        assert!(medium[2].icon.as_ref().unwrap().contains(PRE_ICON_PATH));
        assert_eq!(medium[2].tooltip.as_deref(), Some("盘前 101.00"));
        let wide = spans(6, &q);
        assert_eq!(wide[2].text, "101.00");
        assert_eq!(wide[2].icon, medium[2].icon);
        assert_eq!(wide[2].tooltip, medium[2].tooltip);
        assert_eq!(wide[3].text, "+1.00%");
        assert!(matches!(wide[1].tone, Some(WidgetTextTone::Negative)));
        assert!(matches!(wide[3].tone, Some(WidgetTextTone::Positive)));
        let ext = q.extended.as_mut().unwrap();
        ext.session = "post".into();
        ext.change_percent = None;
        let post = spans(6, &q);
        assert_eq!(post.len(), 3);
        assert_eq!(post[2].text, "101.00");
        assert!(post[2].icon.as_ref().unwrap().contains(POST_ICON_PATH));
        assert_eq!(post[2].tooltip.as_deref(), Some("盘后 101.00"));
        q.extended = None;
        assert_eq!(spans(6, &q).len(), 2);
    }

    #[test]
    fn partial_refresh_preserves_rows_and_marks_cached_prices() {
        let stocks = normalize_watchlist(
            r#"[{"market":"a","code":"600519"},{"market":"hk","code":"700"},{"market":"us","code":"AAPL"}]"#,
        );
        let mut quote = parse_eastmoney_single(r#"{"rc":0,"data":{"f43":21.75,"f170":-1.5}}"#)
            .unwrap()
            .pop()
            .unwrap();
        quote.name = "Company name".into();
        let mut previous = quote.clone();
        previous.change_percent = Some(1.5);
        let card = watchlist_card(
            &stocks,
            &HashMap::from([(instrument_key(&stocks[0]), quote.clone())]),
            &HashMap::from([(instrument_key(&stocks[1]), previous)]),
            false,
            WidgetRequest {
                width: 6,
                ..Default::default()
            },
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
        assert!(rows[0].subtitle.is_none());
        assert_eq!(
            rows[2].icon.as_deref(),
            Some("url:https://financialmodelingprep.com/image-stock/AAPL.png")
        );
        let fresh = rows[0].accessories.as_ref().unwrap();
        assert_eq!(fresh[0].text, "21.75");
        assert!(fresh[0].tone.is_none());
        assert_eq!(fresh[1].text, "-1.50%");
        assert!(matches!(fresh[1].tone, Some(WidgetTextTone::Negative)));
        let cached = rows[1].accessories.as_ref().unwrap();
        assert_eq!(cached[1].text, "+1.50%");
        assert!(matches!(cached[1].tone, Some(WidgetTextTone::Positive)));
        assert_eq!(rows[1].subtitle.as_deref(), Some("widget_cached_quote"));
        assert_eq!(
            rows[2].accessories.as_ref().unwrap()[0].text,
            "quote_unavailable"
        );
        let actions = card.actions.unwrap();
        for row in rows {
            assert!(actions
                .iter()
                .any(|a| Some(&a.id) == row.action_id.as_ref()));
        }
    }

    #[test]
    fn empty_watchlist_can_be_opened_but_removed_stocks_cannot() {
        let card = watchlist_card(
            &[],
            &HashMap::new(),
            &HashMap::new(),
            false,
            WidgetRequest {
                width: 6,
                ..Default::default()
            },
            false,
            str::to_owned,
        );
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
