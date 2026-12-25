use crate::instruments::Instrument;
use crate::providers::{currency_for_market, days_from_civil, url_encode, ProviderId, Quote};
use std::collections::HashMap;
use wox_plugin::types::{ContextData, Query, WoxImage};

pub const PLUGIN_ICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48' viewBox='0 0 48 48'><rect width='48' height='48' rx='14' fill='#1a4a5c'/><path d='M15 14v22M24 11v26M33 8v24' fill='none' stroke='#cbd5e1' stroke-width='2' stroke-linecap='round'/><rect x='11.5' y='21' width='7' height='9' rx='1.5' fill='#fb7185'/><rect x='20.5' y='17' width='7' height='11' rx='1.5' fill='#34d399'/><rect x='29.5' y='13' width='7' height='13' rx='1.5' fill='#6ee7b7'/></svg>";
pub const DOWN_ICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48' viewBox='0 0 48 48'><rect width='48' height='48' rx='14' fill='#1a4a5c'/><path d='M15 10v24M24 12v26M33 16v20' fill='none' stroke='#cbd5e1' stroke-width='2' stroke-linecap='round'/><rect x='11.5' y='14' width='7' height='13' rx='1.5' fill='#fda4af'/><rect x='20.5' y='18' width='7' height='11' rx='1.5' fill='#fb7185'/><rect x='29.5' y='22' width='7' height='9' rx='1.5' fill='#e11d48'/></svg>";
pub const FLAT_ICON_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48' viewBox='0 0 48 48'><rect width='48' height='48' rx='14' fill='#1a4a5c'/><path d='M15 14v22M24 12v24M33 14v22' fill='none' stroke='#cbd5e1' stroke-width='2' stroke-linecap='round'/><rect x='11.5' y='18' width='7' height='11' rx='1.5' fill='#94a3b8'/><rect x='20.5' y='16' width='7' height='12' rx='1.5' fill='#cbd5e1'/><rect x='29.5' y='18' width='7' height='11' rx='1.5' fill='#94a3b8'/></svg>";

pub(crate) const PRE_ICON_PATH: &str = "M6 2 4 4h4zm-.5 3.5V7h1V5.5zM2.818 6.611l-.707.707 1.06 1.061.708-.707zm6.364 0-1.06 1.061.706.707 1.06-1.06zM6 8.001a2.51 2.51 0 0 0-2.45 2H1v1h10v-1H8.45A2.51 2.51 0 0 0 6 8";
pub(crate) const POST_ICON_PATH: &str = "M8.2 1.8a4.8 4.8 0 1 0 3.6 8.1A3.8 3.8 0 0 1 8.2 1.8z";

pub fn action_price_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17 7c-1-3-10-3-10 1 0 5 10 3 10 8 0 4-9 4-10 1M12 3v18"/></svg>"#,
    )
}

pub fn action_code_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M10 4 7 20M17 4l-3 16M4 9h16M3 15h16"/></svg>"#,
    )
}

pub fn action_open_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5M19 5l-9 9"/><path d="M13 7H6a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-7"/></svg>"#,
    )
}

pub fn action_add_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12h14"/></svg>"#,
    )
}

pub fn action_remove_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6h16M4 12h8M4 18h4m5-1h8"/></svg>"#,
    )
}

pub fn action_detail_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 4v16h17M7 14l4-5 4 3 5-7"/></svg>"#,
    )
}

pub fn action_position_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 6.5l4 4M4 20h4l10.5-10.5a2.83 2.83 0 1 0-4-4L4 16v4z"/></svg>"#,
    )
}

pub fn action_back_icon() -> WoxImage {
    WoxImage::svg(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m10 5-7 7 7 7M3 12h18"/></svg>"#,
    )
}

pub fn primary_hotkey(platform: &str, key: &str) -> String {
    let modifier = if platform.eq_ignore_ascii_case("darwin") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}+{key}")
}

pub const SORT_DEFAULT: &str = "default";
pub const SORT_CHANGE_DESC: &str = "desc";
pub const SORT_CHANGE_ASC: &str = "asc";
pub const POSITION_SORT_KEYS: &[&str] = &["profit_desc", "profit_asc", "return_desc", "return_asc"];

pub fn is_position_sort(sort: &str) -> bool {
    POSITION_SORT_KEYS.contains(&sort)
}

pub fn selected_sort(query: &Query, watchlist: bool) -> String {
    let value = query.refinements.get("sort").map(String::as_str).unwrap_or("");
    if watchlist && is_position_sort(value) {
        return value.to_string();
    }
    if value == SORT_CHANGE_DESC || value == SORT_CHANGE_ASC {
        value.to_string()
    } else {
        SORT_DEFAULT.to_string()
    }
}

pub struct QuoteRow {
    pub instrument: Instrument,
    pub quote: Option<Quote>,
}

pub fn order_quote_rows(
    instruments: &[Instrument],
    quotes: &[Option<Quote>],
    sort: &str,
) -> Vec<QuoteRow> {
    let mut rows: Vec<(usize, Instrument, Option<Quote>)> = instruments
        .iter()
        .enumerate()
        .map(|(i, inst)| (i, inst.clone(), quotes.get(i).cloned().flatten()))
        .collect();
    let (metric, direction): (Option<&str>, i8) = match sort {
        "profit_desc" => (Some("profit"), -1),
        "profit_asc" => (Some("profit"), 1),
        "return_desc" => (Some("returnPercent"), -1),
        "return_asc" => (Some("returnPercent"), 1),
        SORT_CHANGE_DESC => (None, -1),
        SORT_CHANGE_ASC => (None, 1),
        _ => {
            return rows
                .into_iter()
                .map(|(_, instrument, quote)| QuoteRow { instrument, quote })
                .collect();
        }
    };

    let keys: Vec<(u8, f64)> = rows
        .iter()
        .map(|(_, inst, quote)| {
            let val = if let Some(m) = metric {
                position_performance(inst, quote.as_ref()).and_then(|p| {
                    if m == "profit" {
                        Some(p.profit)
                    } else {
                        p.return_percent
                    }
                })
            } else {
                quote.as_ref().and_then(|q| q.change_percent)
            };
            if let Some(v) = val.filter(|v| v.is_finite()) {
                (0, v)
            } else {
                let held = inst.shares.parse::<f64>().is_ok_and(|s| s > 0.0);
                let group = if metric.is_some() && !held { 2 } else { 1 };
                (group, 0.0)
            }
        })
        .collect();

    rows.sort_by(|left, right| {
        let a = keys[left.0];
        let b = keys[right.0];
        a.0.cmp(&b.0)
            .then_with(|| {
                let diff = (a.1 - b.1) * (direction as f64);
                diff.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.0.cmp(&right.0))
    });

    rows.into_iter()
        .map(|(_, instrument, quote)| QuoteRow { instrument, quote })
        .collect()
}

pub fn query_text(query: &Query) -> String {
    query.search.trim().chars().take(40).collect()
}

pub fn format_relative_time(
    unix_secs: u64,
    now_secs: u64,
    labels: &HashMap<String, String>,
) -> String {
    if unix_secs == 0 || now_secs == 0 {
        return String::new();
    }
    let delta = now_secs.saturating_sub(unix_secs);
    let get = |k: &str| labels.get(k).map(String::as_str).unwrap_or("");
    if delta < 60 {
        return get("relative_now").to_string();
    }
    let minutes = delta / 60;
    if minutes < 60 {
        let tpl = get(if minutes == 1 {
            "relative_minute"
        } else {
            "relative_minutes"
        });
        return tpl.replace("{n}", &minutes.to_string());
    }
    let hours = delta / 3600;
    if hours < 24 {
        let tpl = get(if hours == 1 {
            "relative_hour"
        } else {
            "relative_hours"
        });
        return tpl.replace("{n}", &hours.to_string());
    }
    let days = delta / 86400;
    let tpl = get(if days == 1 {
        "relative_day"
    } else {
        "relative_days"
    });
    tpl.replace("{n}", &days.to_string())
}

pub struct BadgeSvg {
    pub markup: String,
    pub width: f64,
    pub height: f64,
}

pub fn badge_svg(
    text: &str,
    change: Option<f64>,
    width: f64,
    theme: &str,
    session: Option<&str>,
) -> BadgeSvg {
    let chg = change.unwrap_or(0.0);
    let up = chg > 0.0;
    let down = chg < 0.0;
    let label_color = if up || down { "#FFFFFF" } else { theme };
    let fill = if up {
        "#027A48"
    } else if down {
        "#B42318"
    } else {
        theme
    };
    let background = if text.is_empty() {
        String::new()
    } else if up || down {
        format!(r#"<rect width="{width}" height="22" rx="4" fill="{fill}"/>"#)
    } else {
        format!(r#"<rect width="{width}" height="22" rx="4" fill="{fill}" fill-opacity="0.05"/>"#)
    };
    let icon = match session {
        Some("pre") => format!(
            r##"<path fill="#FFC043" transform="translate(5 5) scale(0.92)" d="{PRE_ICON_PATH}"/>"##
        ),
        Some(_) => format!(
            r##"<path fill="#FFC043" transform="translate(5 5) scale(0.92)" d="{POST_ICON_PATH}"/>"##
        ),
        None => String::new(),
    };
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let inset = if session.is_some() { "&#8203;     " } else { "" };
    let label_el = if text.is_empty() {
        String::new()
    } else {
        let half = width / 2.0;
        format!(
            r#"<text x="{half}" y="15" text-anchor="middle" font-size="11" fill="{label_color}">{inset}{escaped}</text>"#
        )
    };
    let markup = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="22" viewBox="0 0 {width} 22">{background}{icon}{label_el}</svg>"#
    );
    BadgeSvg {
        markup,
        width,
        height: 22.0,
    }
}

pub fn price_decimals(value: f64) -> usize {
    let abs = value.abs();
    if abs == 0.0 || abs >= 1.0 {
        2
    } else if abs >= 0.01 {
        4
    } else if abs >= 0.0001 {
        6
    } else {
        8
    }
}

pub fn format_price(value: Option<f64>) -> String {
    match value {
        Some(v) if v.is_finite() => {
            let digits = price_decimals(v);
            format!("{v:.digits$}")
        }
        _ => String::new(),
    }
}

pub fn format_fixed(value: Option<f64>, digits: usize) -> String {
    match value {
        Some(v) if v.is_finite() => format!("{v:.digits$}"),
        _ => String::new(),
    }
}

pub fn signed_fixed(value: Option<f64>, digits: usize) -> String {
    let text = format_fixed(value, digits);
    if text.is_empty() {
        return text;
    }
    if value.is_some_and(|v| v > 0.0) {
        format!("+{text}")
    } else {
        text
    }
}

pub fn format_grouped_2(value: f64) -> String {
    let raw = format!("{:.2}", value.abs());
    let (int_part, frac_part) = raw.split_once('.').unwrap_or((&raw, "00"));
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (idx, ch) in int_part.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let int_fmt: String = grouped.chars().rev().collect();
    format!("{int_fmt}.{frac_part}")
}

pub fn price_symbol(currency: &str) -> String {
    match currency {
        "USD" => "$".to_string(),
        "HKD" => "HK$".to_string(),
        "CNY" => "¥".to_string(),
        other => format!("{other} "),
    }
}

pub struct PositionPerf {
    pub profit: f64,
    pub return_percent: Option<f64>,
}

pub fn position_performance(instrument: &Instrument, quote: Option<&Quote>) -> Option<PositionPerf> {
    let shares: f64 = instrument.shares.parse().ok().filter(|s| *s > 0.0)?;
    if instrument.avg_cost.is_empty() {
        return None;
    }
    let price = quote.map(|q| q.price).filter(|p| p.is_finite())?;
    let cost: f64 = instrument.avg_cost.parse().ok()?;
    let diff = price - cost;
    let profit = diff * shares;
    if !profit.is_finite() {
        return None;
    }
    let return_percent = if cost > 0.0 {
        Some(diff / cost * 100.0)
    } else {
        None
    };
    Some(PositionPerf {
        profit,
        return_percent,
    })
}

#[derive(Debug, Clone, Default)]
pub struct BadgeEntry {
    pub text: String,
    pub change: Option<f64>,
    pub session: Option<String>,
}

pub fn position_badges(item: Option<&Instrument>, quote: Option<&Quote>) -> [BadgeEntry; 2] {
    let mut badges = [BadgeEntry::default(), BadgeEntry::default()];
    let Some(item) = item else {
        return badges;
    };
    if item.avg_cost.is_empty() && item.shares.is_empty() {
        return badges;
    }
    let currency = quote
        .map(|q| q.currency.as_str())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| currency_for_market(item.market));
    let symbol = price_symbol(currency);
    let shares_text = if item.shares.is_empty() {
        "—"
    } else {
        item.shares.as_str()
    };
    let cost_text = if item.avg_cost.is_empty() {
        "—".to_string()
    } else {
        format!("{symbol}{}", item.avg_cost)
    };
    badges[0].text = format!("{shares_text}@{cost_text}");
    let Some(perf) = position_performance(item, quote) else {
        return badges;
    };
    let amount = format_grouped_2(perf.profit);
    let pct = signed_fixed(perf.return_percent, 2);
    let sign = if perf.profit > 0.0 {
        "+"
    } else if perf.profit < 0.0 {
        "-"
    } else {
        ""
    };
    let pct_suffix = if pct.is_empty() {
        String::new()
    } else {
        format!(" ({pct}%)")
    };
    badges[1] = BadgeEntry {
        text: format!("{sign}{symbol}{amount}{pct_suffix}"),
        change: Some(perf.profit),
        session: None,
    };
    badges
}

pub fn quote_badges(
    holding: Option<&Instrument>,
    quote: Option<&Quote>,
    labels: &HashMap<String, String>,
) -> Vec<BadgeEntry> {
    let pos = position_badges(holding, quote);
    let price_text = format_price(quote.map(|q| q.price));
    let pct = signed_fixed(quote.and_then(|q| q.change_percent), 2);
    let ext = quote.and_then(|q| q.extended.as_ref());
    let ext_pct = signed_fixed(ext.and_then(|e| e.change_percent), 2);
    let session_label = match ext.map(|e| e.session.as_str()) {
        Some("pre") => labels.get("session_pre").map(String::as_str).unwrap_or("Pre"),
        Some(_) => labels.get("session_post").map(String::as_str).unwrap_or("Post"),
        None => "",
    };
    vec![
        pos[0].clone(),
        pos[1].clone(),
        BadgeEntry {
            text: price_text,
            change: None,
            session: None,
        },
        BadgeEntry {
            text: if pct.is_empty() {
                String::new()
            } else {
                format!("{pct}%")
            },
            change: quote.and_then(|q| q.change),
            session: None,
        },
        BadgeEntry {
            text: if ext_pct.is_empty() {
                String::new()
            } else {
                format!("{session_label} {ext_pct}%")
            },
            change: ext.and_then(|e| e.change),
            session: ext.map(|e| e.session.clone()),
        },
    ]
}

pub fn quote_badge_widths(rows: &[Vec<BadgeEntry>]) -> [f64; 5] {
    let mut widths = [0.0_f64; 5];
    for badges in rows {
        for (idx, badge) in badges.iter().enumerate().take(5) {
            if badge.text.is_empty() {
                continue;
            }
            let text_width: f64 = badge
                .text
                .chars()
                .map(|ch| {
                    if (ch as u32) > 127 {
                        12.0
                    } else if ch == '.' || ch == ' ' {
                        4.0
                    } else if ch == '%' || ch == '@' {
                        10.0
                    } else {
                        7.0
                    }
                })
                .sum();
            let pad = if badge.session.is_some() { 22.0 } else { 14.0 };
            widths[idx] = widths[idx].max((text_width + pad).ceil());
        }
    }
    widths
}

pub fn logo_url(instrument: &Instrument) -> Option<String> {
    let sym = ProviderId::Yahoo.symbol_for(instrument);
    if sym.is_empty() {
        return None;
    }
    Some(format!(
        "https://financialmodelingprep.com/image-stock/{}.png",
        url_encode(&sym)
    ))
}

pub fn logo_icon(instrument: &Instrument) -> Option<WoxImage> {
    logo_url(instrument).map(WoxImage::url)
}

pub fn quote_icon(change: Option<f64>) -> WoxImage {
    let chg = change.unwrap_or(0.0);
    let svg = if chg > 0.0 {
        PLUGIN_ICON_SVG
    } else if chg < 0.0 {
        DOWN_ICON_SVG
    } else {
        FLAT_ICON_SVG
    };
    WoxImage::svg(svg)
}

pub fn context_data(instrument: &Instrument) -> ContextData {
    let mut data = HashMap::new();
    data.insert("quoteId".to_string(), instrument.quote_id.clone());
    data.insert("code".to_string(), instrument.code.clone());
    data.insert("name".to_string(), instrument.name.clone());
    data.insert("market".to_string(), instrument.market.as_str().to_string());
    data
}

pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

fn nth_sunday_of_month(year: i64, month: u32, nth: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    // 1970-01-01 was Thursday (4). Sunday is 0.
    let weekday = (first + 4).rem_euclid(7);
    let offset = (7 - weekday) % 7;
    first + offset + (nth - 1) * 7
}

fn tz_offset_secs(unix_secs: u64, timezone: &str) -> i64 {
    match timezone {
        "Asia/Shanghai" | "Asia/Hong_Kong" | "Asia/Chongqing" | "Asia/Taipei" => 8 * 3600,
        "America/New_York" => {
            let secs = unix_secs as i64;
            let days = secs.div_euclid(86400);
            let (year, _, _) = civil_from_days(days);
            let dst_start = nth_sunday_of_month(year, 3, 2) * 86400 + 7 * 3600;
            let dst_end = nth_sunday_of_month(year, 11, 1) * 86400 + 6 * 3600;
            if secs >= dst_start && secs < dst_end {
                -4 * 3600
            } else {
                -5 * 3600
            }
        }
        _ => 0,
    }
}

pub fn format_date_label(unix_secs: u64, timezone: &str, period: &str) -> String {
    let offset = tz_offset_secs(unix_secs, timezone);
    let local = (unix_secs as i64) + offset;
    let days = local.div_euclid(86400);
    let rem = local.rem_euclid(86400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let (year, month, day) = civil_from_days(days);
    match period {
        "intraday" => format!("{hour:02}:{minute:02}"),
        "week" => format!("{day:02}/{month:02}, {hour:02}:{minute:02}"),
        _ => format!("{day:02}/{month:02}/{year:04}"),
    }
}
